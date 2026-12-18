//! Foreground loopback relay. No plaintext protocol or conversation storage.
mod rooms;
use pair_wire::{Packet, Socket, random, read, send};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rooms::Rooms;
use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer};
use std::{
    fs::{DirBuilder, OpenOptions},
    io::{self, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, accept_with_config};

const POLL: Duration = Duration::from_millis(10);
const PING: Duration = Duration::from_secs(15);

const CA_NAME: &str = "pair test relay CA";

/// The CA and the certificate it signed for `host`, with that one's key. Their
/// subjects must differ. OpenSSL takes a certificate whose issuer has its own
/// name for a self-signed one, and never looks for the CA.
fn issue(host: &str) -> Result<(Certificate, Certificate, KeyPair), rcgen::Error> {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, CA_NAME);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages.push(KeyUsagePurpose::KeyCertSign);
    let key = KeyPair::generate()?;
    let ca = params.self_signed(&key)?;
    let issuer = Issuer::new(params, key);
    let mut params = CertificateParams::new(vec![host.into()])?;
    params.distinguished_name.push(DnType::CommonName, host);
    // OpenSSL's strict mode asks for it.
    params.use_authority_key_identifier_extension = true;
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, &issuer)?;
    Ok((ca, cert, key))
}

fn certificates(host: &str) -> io::Result<(Vec<u8>, ServerConfig)> {
    let (ca, cert, key) = issue(host).map_err(io::Error::other)?;
    let config = ServerConfig::builder_with_provider(pair_wire::provider())
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .map_err(io::Error::other)?;
    Ok((ca.der().to_vec(), config))
}

pub struct Relay {
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    rooms: Arc<Mutex<Rooms>>,
    #[cfg(feature = "test-hooks")]
    inspect: Arc<dyn Fn(&mut Packet) + Sync + Send>,
}

impl Relay {
    pub fn bind(dir: &Path) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let (ca, tls) = certificates("localhost")?;
        let credential = random::<32>()?;
        // No existing directory, reusable keys, system trust changes or
        // credentials in process arguments. The CA signing key is gone.
        DirBuilder::new().mode(0o700).create(dir)?;
        let save = |name: &str, data: &[u8]| {
            OpenOptions::new()
                .mode(0o600)
                .create_new(true)
                .write(true)
                .open(dir.join(name))?
                .write_all(data)
        };
        save("ca.der", &ca)?;
        save("create.key", &credential)?;
        save("port", listener.local_addr()?.port().to_string().as_bytes())?;
        Ok(Self {
            listener,
            tls: tls.into(),
            rooms: Arc::new(Mutex::new(Rooms::new(credential))),
            #[cfg(feature = "test-hooks")]
            inspect: Arc::new(|_| {}),
        })
    }

    #[cfg(feature = "test-hooks")]
    pub fn inspect(&mut self, hook: impl Fn(&mut Packet) + Sync + Send + 'static) {
        self.inspect = Arc::new(hook);
    }

    // A new process at the same TLS endpoint with no memory of old rooms.
    #[cfg(feature = "test-hooks")]
    pub fn replacement(&self) -> io::Result<Self> {
        Ok(Self {
            listener: self.listener.try_clone()?,
            tls: self.tls.clone(),
            rooms: Arc::new(Mutex::new(Rooms::new(random()?))),
            inspect: self.inspect.clone(),
        })
    }

    pub fn run(self, stop: &AtomicBool, mut log: impl Write) -> io::Result<()> {
        writeln!(
            log,
            "Loopback test relay on {}. Ctrl-C stops.\nFor a forwarded join, copy only ca.der. Keep create.key on this computer.",
            self.listener.local_addr()?
        )?;
        let mut window = Instant::now();
        let mut attempts = 0;
        thread::scope(|scope| {
            let mut active = Vec::<thread::ScopedJoinHandle<()>>::new();
            while !stop.load(Ordering::Relaxed) {
                if window.elapsed() >= Duration::from_secs(1) {
                    window = Instant::now();
                    attempts = 0;
                    self.rooms.lock().unwrap().expire();
                }
                match self.listener.accept() {
                    Ok((tcp, _)) => {
                        active.retain(|h| !h.is_finished());
                        attempts += 1;
                        if active.len() < 40 && attempts <= 64 {
                            active.push(scope.spawn(|| {
                                let _ = self.connection(tcp, stop);
                            }));
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::ConnectionAborted | io::ErrorKind::Interrupted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => {
                        writeln!(log, "Could not accept a connection. Retrying.")?;
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
            Ok(())
        })
    }

    fn connection(&self, tcp: TcpStream, stop: &AtomicBool) -> io::Result<()> {
        let tcp = Socket::new(tcp)?;
        let tls = ServerConnection::new(self.tls.clone()).map_err(io::Error::other)?;
        let mut ws = accept_with_config(StreamOwned::new(tls, tcp), Some(pair_wire::config()))
            .map_err(|_| pair_wire::invalid())?;
        ws.get_mut().sock.polling(POLL)?;
        let mut pong = true;
        let mut ping = Instant::now();
        let first = loop {
            if stop.load(Ordering::Relaxed) || ping.elapsed() > Duration::from_secs(3) {
                return Ok(());
            }
            if let Some(p) = read(&mut ws, &mut pong)? {
                break p;
            }
        };
        #[cfg(feature = "test-hooks")]
        let first = {
            let mut p = first;
            (self.inspect)(&mut p);
            p
        };
        let (tx, rx) = mpsc::sync_channel(8);
        let claim = self.rooms.lock().unwrap().claim(first, tx);
        let member = match claim {
            Ok(m) => m,
            Err(reply) => return send(&mut ws, reply),
        };
        let result = (|| {
            let mut window = Instant::now();
            let mut count = 0;
            while !stop.load(Ordering::Relaxed) {
                if ping.elapsed() >= PING {
                    if !pong {
                        break;
                    }
                    ws.send(Message::Ping(Default::default()))
                        .map_err(|_| pair_wire::invalid())?;
                    pong = false;
                    ping = Instant::now();
                }
                loop {
                    match rx.try_recv() {
                        Ok(p) => send(&mut ws, p)?,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return send(&mut ws, Packet::Close),
                    }
                }
                if let Some(packet) = read(&mut ws, &mut pong)? {
                    if window.elapsed() >= Duration::from_secs(1) {
                        window = Instant::now();
                        count = 0;
                    }
                    count += 1;
                    if count > 64 {
                        break;
                    }
                    #[cfg(feature = "test-hooks")]
                    let packet = {
                        let mut p = packet;
                        (self.inspect)(&mut p);
                        // Empty DATA is impossible on the wire. The test hook
                        // can drop just the record (zero) or its socket too.
                        if let Packet::Data(epoch, bytes) = &p
                            && bytes.is_empty()
                        {
                            if *epoch == 0 {
                                continue;
                            }
                            break;
                        }
                        p
                    };
                    if !self.rooms.lock().unwrap().route(member, packet) {
                        // A peer Close may have raced our read. Deliver its
                        // queued authenticated Stop or final Update first.
                        while let Ok(p) = rx.try_recv() {
                            send(&mut ws, p)?;
                        }
                        return send(&mut ws, Packet::Close);
                    }
                }
            }
            Ok(())
        })();
        self.rooms.lock().unwrap().disconnect(member);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ca_and_its_certificate_have_different_names() {
        let (ca, cert, _) = issue("localhost").unwrap();
        let count = |cert: &Certificate, name: &str| {
            let der = cert.der().windows(name.len());
            der.filter(|part| *part == name.as_bytes()).count()
        };
        // Issuer and subject, then just the issuer.
        assert_eq!((count(&ca, CA_NAME), count(&cert, CA_NAME)), (2, 1));
        // Subject and alternative name. Clients check the second.
        assert_eq!(count(&cert, "localhost"), 2);
    }

    #[test]
    fn wrong_hostname_under_the_correct_ca_is_refused() {
        let (ca, tls) = certificates("wrong.invalid").unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let session = ServerConnection::new(tls.into()).unwrap();
            let stream = StreamOwned::new(session, Socket::new(tcp).unwrap());
            assert!(accept_with_config(stream, Some(pair_wire::config())).is_err());
        });
        assert!(pair_wire::connect(port, ca).is_err());
        server.join().unwrap();
    }
}
