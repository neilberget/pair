//! Binary routing records. No application frames, session IDs or Noise keys.
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, protocol::WebSocketConfig};

// The loopback prototype uses classical TLS and X25519 Noise. Keep the
// same provider across clients and relay, including the musl builds.
#[allow(deprecated, reason = "ring has no post-quantum algorithms")]
pub fn provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    rustls::crypto::ring::default_provider().into()
}

pub type Room = [u8; 16];
pub type Key = [u8; 32];
pub const MAX_NOISE: usize = 65535;
const MAX: usize = MAX_NOISE + 9;

pub fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("OS randomness unavailable"))?;
    Ok(bytes)
}

// Ready identifies one attachment of both slots. Never deliver delayed data
// from a retired attachment to the replacement connection.
pub enum Packet {
    Create(Room, Key),
    Join(Room),
    Resume(Room, Key),
    Ticket(Key),
    Ready(u64),
    Data(u64, Vec<u8>),
    Pause,
    Close,
    Denied,
    Busy,
}

pub fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

impl Packet {
    fn encode(self) -> io::Result<Vec<u8>> {
        Ok(match self {
            Self::Create(id, key) => [&[1][..], &id, &key].concat(),
            Self::Join(id) => [&[2][..], &id].concat(),
            Self::Resume(id, key) => [&[3][..], &id, &key].concat(),
            Self::Ticket(key) => [&[4][..], &key].concat(),
            Self::Ready(n) => [&[5][..], &n.to_be_bytes()].concat(),
            Self::Data(n, data) if (1..=MAX_NOISE).contains(&data.len()) => {
                [&[6][..], &n.to_be_bytes(), &data].concat()
            }
            Self::Data(..) => return Err(invalid()),
            Self::Pause => vec![7],
            Self::Close => vec![8],
            Self::Denied => vec![9],
            Self::Busy => vec![10],
        })
    }

    fn decode(bytes: &[u8]) -> io::Result<Self> {
        fn array<const N: usize>(slice: &[u8]) -> io::Result<[u8; N]> {
            slice.try_into().map_err(|_| invalid())
        }
        Ok(match bytes {
            [1, fields @ ..] if fields.len() == 48 => {
                Self::Create(array(&fields[..16])?, array(&fields[16..])?)
            }
            [2, id @ ..] => Self::Join(array(id)?),
            [3, fields @ ..] if fields.len() == 48 => {
                Self::Resume(array(&fields[..16])?, array(&fields[16..])?)
            }
            [4, key @ ..] => Self::Ticket(array(key)?),
            [5, n @ ..] => Self::Ready(u64::from_be_bytes(array(n)?)),
            [6, fields @ ..] if (9..=MAX_NOISE + 8).contains(&fields.len()) => Self::Data(
                u64::from_be_bytes(array(&fields[..8])?),
                fields[8..].to_vec(),
            ),
            [7] => Self::Pause,
            [8] => Self::Close,
            [9] => Self::Denied,
            [10] => Self::Busy,
            _ => return Err(invalid()),
        })
    }
}

pub fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX))
        .max_frame_size(Some(MAX))
        .read_buffer_size(8192)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX)
}

// A per-syscall timeout alone lets a slow stream of bytes keep a TLS
// handshake or fragmented WebSocket read alive indefinitely. Bound the
// upgrade as a whole, then regularly return control to the event loop.
pub struct Socket {
    tcp: TcpStream,
    deadline: Instant,
    tick: Option<Duration>,
}

impl Socket {
    pub fn new(tcp: TcpStream) -> io::Result<Self> {
        // macOS can inherit the listener's nonblocking flag.
        tcp.set_nonblocking(false)?;
        tcp.set_nodelay(true)?;
        Ok(Self {
            tcp,
            deadline: Instant::now() + Duration::from_secs(3),
            tick: None,
        })
    }

    pub fn polling(&mut self, tick: Duration) -> io::Result<()> {
        self.remaining()?;
        self.tcp.set_read_timeout(Some(tick))?;
        self.tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
        self.tick = Some(tick);
        self.deadline = Instant::now() + tick;
        Ok(())
    }

    pub fn stopping(&self) -> io::Result<()> {
        self.tcp.set_write_timeout(Some(Duration::from_millis(200)))
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| ErrorKind::TimedOut.into())
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(tick) = self.tick {
            if Instant::now() >= self.deadline {
                self.deadline = Instant::now() + tick;
                return Err(ErrorKind::WouldBlock.into());
            }
        } else {
            self.tcp.set_read_timeout(Some(self.remaining()?))?;
        }
        self.tcp.read(buf)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.tick.is_none() {
            self.tcp.set_write_timeout(Some(self.remaining()?))?;
        }
        self.tcp.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

pub type Client = WebSocket<StreamOwned<ClientConnection, Socket>>;

pub fn connect(port: u16, ca: Vec<u8>) -> io::Result<Client> {
    Trust::from_der(ca)?.connect(port)
}

/// Parse the local trust anchor before committing a session. Reconnects
/// use the same root, even if the file changes while the bridge is running.
pub struct Trust(std::sync::Arc<ClientConfig>);

impl Trust {
    pub fn from_der(ca: Vec<u8>) -> io::Result<Self> {
        let mut roots = RootCertStore::empty();
        roots.add(ca.into()).map_err(|_| invalid())?;
        let config_tls = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|_| invalid())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self(config_tls.into()))
    }

    pub fn connect(&self, port: u16) -> io::Result<Client> {
        let tls = ClientConnection::new(self.0.clone(), "localhost".try_into().unwrap())
            .map_err(|_| invalid())?;
        // No URL from the invitation, DNS, redirects, proxy or system roots.
        let tcp = TcpStream::connect_timeout(
            &(Ipv4Addr::LOCALHOST, port).into(),
            Duration::from_secs(3),
        )?;
        let tcp = Socket::new(tcp)?;
        let (mut ws, _) = tungstenite::client::client_with_config(
            format!("wss://localhost:{port}/"),
            StreamOwned::new(tls, tcp),
            Some(config()),
        )
        .map_err(|_| io::Error::other("loopback TLS or WebSocket handshake failed"))?;
        ws.get_mut().sock.polling(Duration::from_millis(50))?;
        Ok(ws)
    }
}

pub fn send<S: Read + Write>(ws: &mut WebSocket<S>, packet: Packet) -> io::Result<()> {
    ws.send(Message::Binary(packet.encode()?.into()))
        .map_err(error)
}

fn error(e: tungstenite::Error) -> io::Error {
    match e {
        tungstenite::Error::Io(e) => e,
        tungstenite::Error::ConnectionClosed
        | tungstenite::Error::AlreadyClosed
        | tungstenite::Error::Protocol(
            tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
        ) => ErrorKind::UnexpectedEof.into(),
        _ => invalid(),
    }
}

/// None is a polling tick or WebSocket control traffic. The relay tracks
/// pongs separately from peer data. Tungstenite automatically answers pings.
pub fn read<S: Read + Write>(ws: &mut WebSocket<S>, pong: &mut bool) -> io::Result<Option<Packet>> {
    match ws.read() {
        Ok(Message::Binary(bytes)) => Packet::decode(&bytes).map(Some),
        Ok(Message::Ping(_)) => ws.flush().map(|_| None).map_err(error),
        Ok(Message::Pong(_)) => {
            *pong = true;
            Ok(None)
        }
        Ok(Message::Close(_)) => Err(ErrorKind::UnexpectedEof.into()),
        Ok(_) => Err(invalid()),
        Err(tungstenite::Error::Io(e))
            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            Ok(None)
        }
        Err(e) => Err(error(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_records_have_exact_lengths() {
        for len in [0, MAX_NOISE + 1] {
            assert!(Packet::Data(1, vec![0; len]).encode().is_err());
        }
        let frame = Packet::Data(1, vec![0; MAX_NOISE]).encode().unwrap();
        assert_eq!(frame.len(), MAX);
        assert!(matches!(Packet::decode(&frame),Ok(Packet::Data(1,b)) if b.len()==MAX_NOISE));
        for bytes in [&[6; 9][..], &[2; 16], &[3; 50], &[7, 0], &[8, 1], &[0], &[]] {
            assert!(Packet::decode(bytes).is_err());
        }
    }
}
