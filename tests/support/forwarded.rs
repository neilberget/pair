//! Model the two local ports of an owner-managed tunnel. Forward TCP
//! bytes without terminating TLS. Dropping the pipe cuts both directions.
use super::*;
use std::{
    io,
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, symlink},
    sync::atomic::AtomicU16,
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
        Self::open(client.unwrap().0, relay)
    }

    fn open(client: TcpStream, relay: u16) -> Self {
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

// Keep the same forwarded port for checks, preflights and both conversations.
// Let the clients decide how many TLS connections they need.
pub(super) fn with_forward(relay: u16, run: impl FnOnce(&str, &AtomicU16) + Send) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let target = AtomicU16::new(relay);
    thread::scope(|scope| {
        let test = scope.spawn(|| run(&port, &target));
        let mut pipes = Vec::new();
        while !test.is_finished() {
            match listener.accept() {
                Ok((client, _)) => pipes.push(Pipe::open(client, target.load(Ordering::Relaxed))),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("forward: {e}"),
            }
        }
    });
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

pub(super) fn trust(w: &World, dir: &Path) -> PathBuf {
    let join = w.home.join("trust");
    fs::DirBuilder::new().mode(0o700).create(&join).unwrap();
    fs::copy(dir.join("ca.der"), join.join("ca.der")).unwrap();
    join
}

fn saved_trial(a: World, b: World, server: Server, ids: Option<(String, String)>) -> Trial {
    let explicit = ids.is_some();
    let (x, y) = ids.unwrap_or_else(|| (prepare(&a, CLAUDE), prepare(&b, CODEX)));
    let open = |w: &World, verb: &str, id: &str| {
        if explicit {
            Screen::command(w, &["remote", verb, id, "--via", "desk"])
        } else {
            Screen::command(w, &["remote", verb, "--via", "desk"])
        }
    };
    let mut left = open(&a, "start", &x);
    let mut right = open(&b, "join", &y);
    let token = left.invitation();
    right.until("Paste the invitation");
    for (screen, id, session) in [(&mut left, &x, "claude-1"), (&mut right, &y, "thread-1")] {
        let out = screen.read();
        assert!(out.contains(id) && out.contains(session) && out.contains("desk"));
    }
    Trial {
        left,
        right,
        server,
        a,
        b,
        x,
        y,
        token,
    }
}

#[test]
fn saved_routes_pair_twice_with_fresh_preparations_and_both_approvals() {
    let (a, b) = (World::new(), World::new());
    let rooms = Arc::new(AtomicU32::new(0));
    let seen = rooms.clone();
    let server = Server::new(&a, move |p| {
        if matches!(p, Packet::Create(..) | Packet::Join(..)) {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });
    let relay = a.read("relay/port").parse().unwrap();
    let trust = trust(&b, &server.dir);
    with_forward(relay, |port, _| {
        let local = server.dir.to_str().unwrap();
        let dir = trust.to_str().unwrap();
        for (w, args) in [
            (&a, &["remote", "save", "desk", "--loopback", local][..]),
            (&b, &["remote", "save", "desk", "--forwarded", dir, port]),
        ] {
            assert!(Screen::complete(w, args, true).contains("Verified"));
            assert!(
                Screen::complete(w, &["remote", "check", "--via", "desk"], true)
                    .contains("Verified")
            );
            assert!(!w.state().join("remote").exists());
        }
        assert_eq!(rooms.load(Ordering::Relaxed), 0);
        let mut first = saved_trial(a, b, server, None);
        let log = first.exchange_and_finish("first task");
        for (w, verb) in [(&first.a, "start"), (&first.b, "join")] {
            let out = Screen::complete(w, &["remote", verb, "--via", "desk"], false);
            assert!(out.contains("prepare"));
        }

        // Reset only the fake queue recorder so blocked() detects any early wake.
        fs::remove_file(first.b.home.join("codex-calls")).unwrap();
        let mut second = saved_trial(first.a, first.b, first.server, None);
        assert_ne!(first.x, second.x);
        assert_ne!(first.y, second.y);
        assert!(first.token != second.token);
        assert!(
            !second
                .exchange_and_finish("second task")
                .contains("first task")
        );
        assert!(first.left.code() != second.left.code());
        assert_eq!(log, second.a.ok(CLAUDE, &["log", "--pair", &first.x]));
        assert_eq!(log, second.b.ok(CODEX, &["log", "--pair", &first.y]));
        assert_eq!(rooms.load(Ordering::Relaxed), 4);
        assert_eq!(fs::read_dir(trust).unwrap().count(), 1);
    });
}

#[test]
fn saved_forward_rechecks_the_files_and_the_live_relay_before_claiming() {
    let (a, b, other) = (World::new(), World::new(), World::new());
    let server = Server::new(&a, |_| {});
    let wrong = Server::new(&other, |_| {});
    let relay = a.read("relay/port").parse().unwrap();
    let trust = trust(&b, &server.dir);
    let ca = trust.join("ca.der");
    with_forward(relay, |port, target| {
        let local = server.dir.to_str().unwrap();
        let save = [
            "remote",
            "save",
            "desk",
            "--forwarded",
            trust.to_str().unwrap(),
            port,
        ];
        let check = ["remote", "check", "--via", "desk"];
        let join = ["remote", "join", "--via", "desk"];
        Screen::complete(&a, &["remote", "save", "desk", "--loopback", local], true);
        fs::copy(wrong.dir.join("ca.der"), &ca).unwrap();
        assert!(Screen::complete(&b, &save, false).contains("cannot verify"));
        fs::copy(server.dir.join("ca.der"), &ca).unwrap();
        Screen::complete(&b, &check, false);
        Screen::complete(&b, &save, true);
        let (x, y) = (prepare(&a, CLAUDE), prepare(&b, CODEX));
        for args in [
            &["remote", "start", "--via", "desk"][..],
            &["remote", "start", &y, "--via", "desk"],
        ] {
            assert!(Screen::complete(&b, args, false).contains("can only join"));
        }
        Screen::complete(&b, &["remote", "join", "--via", "desk", "--approve"], false);

        // Replace only the on-disk CA, then point the same tunnel at a
        // different live relay with the original trust files intact.
        fs::copy(wrong.dir.join("ca.der"), &ca).unwrap();
        for args in [&check, &join] {
            assert!(Screen::complete(&b, args, false).contains("changed"));
        }
        fs::copy(server.dir.join("ca.der"), &ca).unwrap();
        target.store(other.read("relay/port").parse().unwrap(), Ordering::Relaxed);
        for args in [&check, &join] {
            assert!(Screen::complete(&b, args, false).contains("cannot verify"));
        }
        assert!(b.ok(CODEX, &["status", "--pair", &y]).contains("prepared"));

        // Explicit handles disambiguate two preparations in each home.
        target.store(relay, Ordering::Relaxed);
        let (u, v) = (prepare(&a, GROK), prepare(&b, GROK));
        let mut t = saved_trial(a, b, server, Some((x, y)));
        t.exchange_and_finish("after repair");
        for (w, id) in [(&t.a, &u), (&t.b, &v)] {
            assert!(w.ok(GROK, &["status", "--pair", id]).contains("prepared"));
        }
    });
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
    let address = listener.local_addr().unwrap();
    let port = address.port().to_string();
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
    assert!(right.until("Paste the invitation").contains(&format!(
        "--forwarded {:?} · wss://localhost:{port}",
        trust.canonicalize().unwrap()
    )));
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
    t.right.answer(&format!(" {} ", t.token));
    let pipe = Pipe::accept(&listener, relay);
    t.right.until("Paste the verification");
    t.right.answer(&t.left.code().to_ascii_uppercase());
    assert!(t.left.until(APPROVE).contains("off this computer"));
    t.first_approval();
    assert!(t.right.read().contains("off this computer"));
    t.blocked();
    t.connect();
    let (a, b, x, y) = (&t.a, &t.b, &t.x, &t.y);
    a.ok(CLAUDE, &["say", "--pair", x, MARKER]);
    wait(|| b.read("codex-calls").contains(MARKER));
    // Stop the joiner just long enough to queue a send before the SSH
    // process exits. Both the accepted connection and listener disappear.
    faults::suspend(&t.right, b, y);
    let pending = faults::submit(b, CODEX, y, "in flight");
    wait(|| faults::snapshot(b, y)["chat"]["pending"].is_object());
    drop(listener);
    drop(pipe);
    faults::resume(&t.right);
    t.left.until("Disconnected.");
    t.right.until("Disconnected.");
    assert!(
        b.run(CODEX, &["say", "--pair", y, "offline"])
            .err
            .contains("Nothing sent")
    );
    t.right
        .until(&format!("Cannot reconnect to wss://localhost:{port}"));
    let listener = TcpListener::bind(address).unwrap();
    listener.set_nonblocking(true).unwrap();
    // A tunnel aimed at a different relay cannot authenticate. Fixing
    // its destination should still recover the original conversation.
    let wrong = Server::new(b, |_| {});
    let bad_pipe = Pipe::accept(&listener, b.read("relay/port").parse().unwrap());
    t.right.until("TLS or WebSocket handshake failed");
    drop((bad_pipe, wrong));
    let _restored = Pipe::accept(&listener, relay);
    t.left.until("Reconnected.");
    t.right.until("Reconnected.");
    assert!(pending.wait_with_output().unwrap().status.success());
    wait(|| b.read("codex-calls").contains("Ready to send again."));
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
    assert_eq!(log.matches("in flight").count(), 1);
    assert_eq!(
        b.read("codex-calls")
            .matches("Ready to send again.")
            .count(),
        1
    );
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
