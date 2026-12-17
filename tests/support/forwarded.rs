//! Model the two local ports of an owner-managed tunnel. Forward TCP
//! bytes without terminating TLS. Dropping the pipe cuts both directions.
use super::*;
use std::{
    io,
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, symlink},
};

struct Pipe {
    ends: [TcpStream; 2],
    workers: Vec<thread::JoinHandle<()>>,
}

impl Pipe {
    fn accept(listener: &TcpListener, relay: u16) -> Self {
        let mut client = None;
        wait(|| {
            client = listener.accept().ok();
            client.is_some()
        });
        let (client, _) = client.unwrap();
        client.set_nonblocking(false).unwrap();
        let server = TcpStream::connect((Ipv4Addr::LOCALHOST, relay)).unwrap();
        let copy = |from: &TcpStream, to: &TcpStream| {
            let mut from = from.try_clone().unwrap();
            let mut to = to.try_clone().unwrap();
            thread::spawn(move || {
                let _ = io::copy(&mut from, &mut to);
                let _ = to.shutdown(Shutdown::Write);
            })
        };
        let workers = vec![copy(&client, &server), copy(&server, &client)];
        Self {
            ends: [client, server],
            workers,
        }
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        for stream in &self.ends {
            let _ = stream.shutdown(Shutdown::Both);
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn trust(w: &World, dir: &Path) -> PathBuf {
    let join = w.home.join("trust");
    fs::DirBuilder::new().mode(0o700).create(&join).unwrap();
    fs::copy(dir.join("ca.der"), join.join("ca.der")).unwrap();
    join
}

#[test]
fn forwarded_check_join_outage_and_recovery() {
    let (a, b) = (World::new(), World::new());
    let packets = Arc::new(AtomicU32::new(0));
    let seen = packets.clone();
    let server = Server::new(&a, move |_| {
        seen.fetch_add(1, Ordering::Relaxed);
    });
    let relay = a.read("relay/port").parse().unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let trust = trust(&b, &server.dir);
    let dir = trust.to_str().unwrap();
    let mut check = Screen::command(&b, &["remote", "check", "--forwarded", dir, &port]);
    let pipe = Pipe::accept(&listener, relay);
    check.exit(true);
    assert!(
        check
            .read()
            .contains(&format!("Verified wss://localhost:{port}"))
    );
    drop(pipe);
    assert_eq!(packets.load(Ordering::Relaxed), 0);
    assert!(!b.state().join("remote").exists());

    let (x, y) = (prepare(&a, CLAUDE), prepare(&b, CODEX));
    let mut left = Screen::open(&a, "start", &x, &server.dir);
    let mut right = Screen::command(&b, &["remote", "join", &y, "--forwarded", dir, &port]);
    let token = left.invitation();
    right.until("Paste the invitation");
    let mut t = Trial {
        left,
        right,
        server,
        a,
        b,
        x,
        y,
        token,
    };
    t.right.answer(&t.token);
    let pipe = Pipe::accept(&listener, relay);
    t.right.until("Paste the verification");
    t.right.answer(&t.left.code());
    assert!(t.left.until(APPROVE).contains("off this computer"));
    t.first_approval();
    assert!(t.right.read().contains("off this computer"));
    t.blocked();
    t.connect();
    let (a, b, x, y) = (&t.a, &t.b, &t.x, &t.y);
    a.ok(CLAUDE, &["say", "--pair", x, MARKER]);
    wait(|| b.read("codex-calls").contains(MARKER));
    drop(pipe);
    t.left.until("Disconnected.");
    t.right.until("Disconnected.");
    assert!(
        b.run(CODEX, &["say", "--pair", y, "offline"])
            .err
            .contains("Nothing sent")
    );
    let _restored = Pipe::accept(&listener, relay);
    t.left.until("Reconnected.");
    t.right.until("Reconnected.");
    b.ok(CODEX, &["say", "--pair", y, "after outage"]);
    assert!(
        a.ok(CLAUDE, &["listen", "--once", "--timeout", "2", "--pair", x])
            .contains("after outage")
    );
    b.ok(CODEX, &["end", "--pair", y]);
    t.left.exit(true);
    t.right.exit(true);
    let log = a.ok(CLAUDE, &["log", "--pair", x]);
    assert_eq!(log, b.ok(CODEX, &["log", "--pair", y]));
    assert!(!log.contains("offline") && log.contains("ended · finished"));
    assert_eq!(b.read("codex-calls").matches(MARKER).count(), 1);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn forwarded_requires_private_ca_only_and_a_local_port() {
    let (a, b) = (World::new(), World::new());
    let server = Server::new(&a, |_| {});
    let port = a.read("relay/port");
    let other = a.home.join("other");
    let _wrong = Relay::bind(&other).unwrap();
    let dir = trust(&b, &other);
    let id = prepare(&b, CODEX);
    let rejected = |path: &Path, port: &str, reason: &str| {
        let path = path.to_str().unwrap();
        for args in [
            &["remote", "check", "--forwarded", path, port][..],
            &["remote", "join", &id, "--forwarded", path, port],
        ] {
            let mut screen = Screen::command(&b, args);
            screen.exit(false);
            let out = screen.read();
            assert!(out.contains(reason), "{reason}");
            assert!(!out.contains("Waiting for the other owner"));
            assert!(!out.contains("Paste the invitation"));
            assert!(b.ok(CODEX, &["status", "--pair", &id]).contains("prepared"));
        }
    };
    rejected(&server.dir, &port, "only ca.der");
    rejected(Path::new("trust"), &port, "absolute path");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    rejected(&dir, &port, "private relay directory");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let link = b.home.join("link");
    symlink(&dir, &link).unwrap();
    rejected(&link.join(""), &port, "private relay directory");
    for invalid in ["0", "65536", "192.0.2.1:443", "https://example.org"] {
        rejected(&dir, invalid, "local forwarded port");
    }
    let ca = dir.join("ca.der");
    fs::write(&ca, "broken").unwrap();
    rejected(&dir, &port, "invalid ca.der");
    fs::set_permissions(&ca, fs::Permissions::from_mode(0o644)).unwrap();
    rejected(&dir, &port, "private relay configuration");
    fs::remove_file(&ca).unwrap();
    symlink(server.dir.join("ca.der"), &ca).unwrap();
    rejected(&dir, &port, "relay configuration");

    for (verb, extra) in [("start", &[][..]), ("join", &["--approve"][..])] {
        let args = [
            &[
                "remote",
                verb,
                &id,
                "--forwarded",
                dir.to_str().unwrap(),
                &port,
            ][..],
            extra,
        ]
        .concat();
        let mut screen = Screen::command(&b, &args);
        screen.exit(false);
        assert!(!screen.read().contains("Paste the invitation"));
    }
    assert!(b.ok(CODEX, &["status", "--pair", &id]).contains("prepared"));
}

#[test]
fn forwarded_check_is_stateless_but_a_failed_join_handshake_is_final() {
    let (a, b) = (World::new(), World::new());
    let server = Server::new(&a, |_| {});
    let port = a.read("relay/port");
    let other = b.home.join("other");
    drop(Relay::bind(&other).unwrap());
    let trust = trust(&b, &other);
    let dir = trust.to_str().unwrap();
    // The other port is closed. The live relay has a different CA.
    for target in [&b.read("other/port"), &port] {
        let mut check = Screen::command(&b, &["remote", "check", "--forwarded", dir, target]);
        check.exit(false);
        assert!(check.read().contains("cannot verify"));
        assert!(!b.state().join("remote").exists());
    }
    let id = prepare(&b, CODEX);
    let args = ["remote", "join", &id, "--forwarded", dir, &port];
    let (_master, slave) = terminal();
    let redirected = b.command(PLAIN, &args).stdin(slave).output().unwrap();
    assert!(!redirected.status.success());
    assert!(String::from_utf8_lossy(&redirected.stderr).contains("redirection"));
    assert!(b.ok(CODEX, &["status", "--pair", &id]).contains("prepared"));
    let mut join = Screen::command(&b, &args);
    join.until("Paste the invitation");
    join.answer(&format!("pair1.{}", "0".repeat(96)));
    join.exit(false);
    assert!(join.read().contains("TLS or WebSocket handshake failed"));
    assert!(b.ok(CODEX, &["status", "--pair", &id]).contains("ended"));
    drop(server);
}
