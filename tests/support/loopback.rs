// Real foreground clients, real TLS termination with an ephemeral CA. Only
// the simulated owner terminals below ever see the disposable invitation.
use super::*;
use pair_relay::Relay;
use pair_wire::Packet;
use std::{
    io::Read,
    os::fd::AsRawFd,
    sync::{Arc, Mutex, atomic::AtomicBool},
};

const MARKER: &str = "private task 2817c7d9";
const APPROVE: &str = "Connect these two sessions?";

struct Server {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Vec<u8>>>,
    dir: PathBuf,
    replacement: Option<Relay>,
}

impl Server {
    fn new(w: &World, hook: impl Fn(&mut Packet) + Send + Sync + 'static) -> Self {
        let dir = w.home.join("relay");
        let mut relay = Relay::bind(&dir).unwrap();
        relay.inspect(hook);
        let replacement = relay.replacement().unwrap();
        Self::serve(dir, relay, Some(replacement))
    }

    fn serve(dir: PathBuf, relay: Relay, replacement: Option<Relay>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let worker = thread::spawn(move || {
            let mut log = vec![];
            relay.run(&flag, &mut log).unwrap();
            log
        });
        Self {
            stop,
            worker: Some(worker),
            dir,
            replacement,
        }
    }

    fn restart(&mut self) {
        self.finish();
        *self = Self::serve(self.dir.clone(), self.replacement.take().unwrap(), None);
    }

    fn finish(&mut self) -> Vec<u8> {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.worker.is_some() {
            self.finish();
        }
    }
}

struct Screen {
    owner: Owner,
    _slave: File,
    output: Vec<u8>,
}

impl Screen {
    fn open(w: &World, verb: &str, id: &str, dir: &Path) -> Self {
        Self::command(
            w,
            &["remote", verb, id, "--loopback", dir.to_str().unwrap()],
        )
    }
    fn command(w: &World, args: &[&str]) -> Self {
        let (master, slave) = terminal();
        // SAFETY: master is an open descriptor for our isolated test PTY.
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        let child = w
            .command(PLAIN, args)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        Self {
            owner: Owner {
                child,
                _master: master,
            },
            _slave: slave,
            output: vec![],
        }
    }
    // Short owner commands and refusals must finish without an invitation.
    #[track_caller]
    fn complete(w: &World, args: &[&str], success: bool) -> String {
        let mut screen = Self::command(w, args);
        screen.exit(success);
        let out = screen.read();
        assert!(!out.contains("pair1.") && !out.contains("Paste the invitation"));
        out
    }
    fn read(&mut self) -> String {
        let mut buf = [0; 4096];
        while let Ok(n) = self.owner._master.read(&mut buf) {
            if n == 0 {
                break;
            }
            self.output.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&self.output).replace('\r', "")
    }
    #[track_caller]
    fn until(&mut self, prompt: &str) -> String {
        let start = Instant::now();
        loop {
            let out = self.read();
            if out.contains(prompt) {
                return out;
            }
            assert!(
                start.elapsed() < BRIDGE_TIMEOUT
                    && self.owner.child.try_wait().unwrap().is_none(),
                "missing {prompt}, last line: {}",
                out.lines()
                    .last()
                    .filter(|s| !s.contains("pair1."))
                    .unwrap_or_default()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn answer(&mut self, line: &str) {
        writeln!(&mut self.owner._master, "{line}").unwrap();
    }
    fn invitation(&mut self) -> String {
        let out = self.until("pair1.");
        out.lines()
            .find(|l| l.starts_with("pair1."))
            .unwrap()
            .into()
    }
    fn code(&mut self) -> String {
        self.until("Verification code ")
            .split("Verification code ")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .into()
    }
    #[track_caller]
    fn exit(&mut self, success: bool) {
        let start = Instant::now();
        while self.owner.child.try_wait().unwrap().is_none() {
            let output = self.read();
            assert!(
                start.elapsed() < BRIDGE_TIMEOUT,
                "did not exit after prompt {}",
                output
                    .lines()
                    .rfind(|line| !line.contains("pair1."))
                    .unwrap_or_default()
            );
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(self.owner.child.wait().unwrap().success(), success);
        self.read();
    }
}

struct Trial {
    left: Screen,
    right: Screen,
    server: Server,
    a: World,
    b: World,
    x: String,
    y: String,
    token: String,
}

impl Trial {
    fn new(hook: impl Fn(&mut Packet) + Send + Sync + 'static) -> Self {
        Self::with_starter(CLAUDE, hook)
    }

    fn with_starter(
        starter: &[(&str, &str)],
        hook: impl Fn(&mut Packet) + Send + Sync + 'static,
    ) -> Self {
        let (a, b) = (World::new(), World::new());
        let (x, y) = (prepare(&a, starter), prepare(&b, CODEX));
        let server = Server::new(&a, hook);
        let mut left = Screen::open(&a, "start", &x, &server.dir);
        let mut right = Screen::open(&b, "join", &y, &server.dir);
        let token = left.invitation();
        assert_eq!(token.len(), 102);
        right.until("Paste the invitation");
        Self {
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

    fn verify(&mut self) {
        self.right.answer(&self.token);
        self.right.until("Paste the verification");
        self.right.answer(&self.left.code());
        self.right.until("Verification matched");
        self.left.until(APPROVE);
    }

    fn first_approval(&mut self) {
        self.left.answer("y");
        self.right.until(APPROVE);
    }

    fn connect(&mut self) {
        self.right.answer("y");
        self.left.until("Connected.");
        self.right.until("Connected.");
    }

    fn exchange_and_finish(&mut self, task: &str) -> String {
        self.blocked();
        self.verify();
        self.blocked();
        self.first_approval();
        self.blocked();
        self.connect();
        let (a, b, x, y) = (&self.a, &self.b, &self.x, &self.y);
        assert!(a.ok(CLAUDE, &["say", "--pair", x, task]).contains("#1"));
        wait(|| b.read("codex-calls").contains(task));
        assert!(b.ok(CODEX, &["say", "--pair", y, "reply"]).contains("#2"));
        assert!(
            a.ok(CLAUDE, &["listen", "--once", "--timeout", "2", "--pair", x])
                .contains("reply")
        );
        a.ok(CLAUDE, &["end", "--pair", x]);
        self.left.exit(true);
        self.right.exit(true);
        let log = a.ok(CLAUDE, &["log", "--pair", x]);
        assert_eq!(log, b.ok(CODEX, &["log", "--pair", y]));
        assert!(log.contains(task) && log.contains("reply") && log.contains("ended · finished"));
        assert_eq!(b.read("codex-calls").matches(task).count(), 1);
        log
    }

    fn blocked(&self) {
        for (w, who, id) in [(&self.a, CLAUDE, &self.x), (&self.b, CODEX, &self.y)] {
            assert!(
                w.run(who, &["say", "--pair", id, MARKER])
                    .err
                    .contains("waiting for both owners")
            );
            self.silent(w, id);
        }
    }
    fn silent(&self, w: &World, id: &str) {
        let bytes = fs::read(w.state().join("remote").join(id).join("state.json")).unwrap();
        let state: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(state["chat"]["log"], serde_json::json!([]));
        assert_eq!(state["notices"], serde_json::json!([]));
        assert!(state["started"].is_null());
        assert!(!w.home.join("codex-calls").exists());
    }

    fn rejected(&mut self) {
        self.left.exit(false);
        self.right.exit(false);
        self.silent(&self.a, &self.x);
        self.silent(&self.b, &self.y);
        self.a.ok(CLAUDE, &["start"]);
        self.b.ok(CODEX, &["start"]);
    }
}

fn absent(haystack: &[u8], needle: &[u8]) {
    assert!(!haystack.windows(needle.len()).any(|s| s == needle));
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn saved_routes_are_private_and_replacement_requires_forget() {
    let (w, other) = (World::new(), World::new());
    let server = Server::new(&w, |_| {});
    let replacement = Server::new(&other, |_| {});
    let dir = server.dir.to_str().unwrap();
    let other_dir = replacement.dir.to_str().unwrap();
    let save = |name: &str, path: &str, ok| {
        Screen::complete(&w, &["remote", "save", name, "--loopback", path], ok)
    };
    let check = ["remote", "check", "--via", "desk"];
    let forget = ["remote", "forget", "desk"];
    for name in ["", "../outside", "a/b", "Desk", "--via", &"a".repeat(49)] {
        assert!(save(name, dir, false).contains("route name"));
    }
    save("desk", dir, true);
    let routes = w.state().join("routes");
    let file = routes.join("desk.json");
    assert_eq!((mode(&routes), mode(&file)), (0o700, 0o600));
    assert!(save("desk", other_dir, false).contains("already exists"));
    let (_master, slave) = terminal();
    let denied = w.command(CODEX, &forget).stdin(slave).output().unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("owner terminal"));
    let verified = Screen::complete(&w, &check, true);
    assert!(verified.contains(&format!(
        "Verified wss://localhost:{}",
        w.read("relay/port")
    )));

    // Forget removes just the name. Neither an agent nor a failed save
    // can replace it, and both relay directories remain usable.
    Screen::complete(&w, &forget, true);
    assert!(!file.exists());
    Screen::complete(&w, &check, false);
    save("desk", other_dir, true);
    save("original", dir, true);
    let verified = Screen::complete(&w, &check, true);
    assert!(verified.contains(&format!(
        "Verified wss://localhost:{}",
        other.read("relay/port")
    )));
}

#[test]
fn saved_routes_contain_only_routing_data_and_refuse_links_or_shared_files() {
    use std::os::unix::fs::symlink;

    let w = World::new();
    let server = Server::new(&w, |_| {});
    let save = [
        "remote",
        "save",
        "desk",
        "--loopback",
        server.dir.to_str().unwrap(),
    ];
    Screen::complete(&w, &save, true);
    let dir = w.state().join("routes");
    let file = dir.join("desk.json");
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let values = data.as_object().unwrap();
    assert_eq!(values.len(), 4);
    assert_eq!(
        data["dir"],
        serde_json::json!(server.dir.canonicalize().unwrap())
    );
    assert_eq!(data["port"], w.read("relay/port").parse::<u16>().unwrap());
    assert_eq!(data["forwarded"], false);
    assert!(data["ca"] == serde_json::json!(fs::read(server.dir.join("ca.der")).unwrap()));

    let other = dir.join("other.json");
    fs::rename(&file, &other).unwrap();
    symlink(&other, &file).unwrap();
    let refused = || {
        Screen::complete(&w, &["remote", "check", "--via", "desk"], false);
        Screen::complete(&w, &["remote", "forget", "desk"], false);
        Screen::complete(&w, &save, false);
        assert!(file.exists());
    };
    refused();
    fs::remove_file(&file).unwrap();
    fs::rename(&other, &file).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    refused();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    refused();
}

#[test]
fn saved_starter_rejects_stale_routes_before_using_the_preparation() {
    let (w, other) = (World::new(), World::new());
    let server = Server::new(&w, |_| {});
    let _other = Server::new(&other, |_| {});
    let dir = server.dir.to_str().unwrap();
    let save = ["remote", "save", "desk", "--loopback", dir];
    let start = ["remote", "start", "--via", "desk"];
    let port = server.dir.join("port");
    let original = w.read("relay/port");
    fs::write(&port, other.read("relay/port")).unwrap();
    assert!(Screen::complete(&w, &save, false).contains("cannot verify"));
    fs::write(&port, &original).unwrap();
    Screen::complete(&w, &save, true);
    let id = prepare(&w, CLAUDE);
    for args in [
        &["remote", "start", "--via", "desk", "--approve"][..],
        &["remote", "start", "--via", "desk", "--loopback", dir],
        &["remote", "start", "--via", "desk", "--via", "desk"],
    ] {
        Screen::complete(&w, args, false);
    }
    let (_master, slave) = terminal();
    let out = w.command(PLAIN, &start).stdin(slave).output().unwrap();
    assert!(!out.status.success());
    absent(&out.stdout, b"pair1.");

    fs::write(&port, other.read("relay/port")).unwrap();
    assert!(Screen::complete(&w, &start, false).contains("changed"));
    fs::write(&port, original).unwrap();
    assert!(
        w.ok(CLAUDE, &["status", "--pair", &id])
            .contains("prepared")
    );
    let key = server.dir.join("create.key");
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    let bad_save = ["remote", "save", "other", "--loopback", dir];
    assert!(Screen::complete(&w, &bad_save, false).contains("private relay configuration"));
    assert!(Screen::complete(&w, &start, false).contains("private relay configuration"));
    assert!(
        w.ok(CLAUDE, &["status", "--pair", &id])
            .contains("prepared")
    );
}

#[test]
fn mutual_approval_and_confidentiality_after_tls_termination() {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let frames = capture.clone();
    let mut t = Trial::new(move |p| {
        let mut buf = frames.lock().unwrap();
        match p {
            Packet::Create(room, key) => {
                buf.extend_from_slice(room);
                buf.extend_from_slice(key);
            }
            Packet::Join(room) => buf.extend_from_slice(room),
            Packet::Data(_, data) => buf.extend_from_slice(data),
            _ => {}
        }
    });
    t.exchange_and_finish(MARKER);
    let (a, b, x, y) = (&t.a, &t.b, &t.x, &t.y);
    let credential = fs::read(t.server.dir.join("create.key")).unwrap();
    let logs = t.server.finish();
    let bytes = capture.lock().unwrap();
    let room = unhex(&t.token[6..38]);
    let secret = &t.token[38..];
    assert!(bytes.starts_with(&room) && bytes.len() > 600 && bytes[16..48] == credential);
    for b in [&*bytes, &logs] {
        absent(b, MARKER.as_bytes());
        absent(b, secret.as_bytes());
        absent(b, &unhex(secret));
    }
    for b in [
        logs,
        t.right.output.clone(),
        fs::read(a.state().join("remote").join(x).join("state.json")).unwrap(),
        fs::read(b.state().join("remote").join(y).join("state.json")).unwrap(),
    ] {
        absent(&b, &credential);
        absent(&b, secret.as_bytes());
        absent(&b, &unhex(secret));
    }
    assert_eq!(t.left.read().matches(secret).count(), 1);
}

#[test]
fn decline_either_approval_and_reject_verification_mismatch() {
    for step in 0..3 {
        let mut t = Trial::new(|_| {});
        if step == 0 {
            t.right.answer(&t.token);
            t.right.until("Paste the verification");
            t.right.answer("0000");
        } else {
            t.verify();
            if step == 1 {
                t.left.answer("n");
            } else {
                t.first_approval();
                t.right.answer("");
            }
        }
        t.rejected();
    }
}

#[test]
fn wrong_invitation_secret_cannot_authenticate() {
    let mut t = Trial::new(|_| {});
    let mut wrong = t.token.clone();
    let last = wrong.pop().unwrap();
    wrong.push(if last == '0' { '1' } else { '0' });
    t.right.answer(&wrong);
    t.rejected();
    assert!(!t.left.read().contains("Verification code"));
    assert!(!t.right.read().contains("Paste the verification"));
}

#[test]
fn competing_joiners_have_one_winner() {
    let mut t = Trial::new(|_| {});
    let mut other = World::new();
    let mut id = prepare(&other, CODEX);
    let mut racer = Screen::open(&other, "join", &id, &t.server.dir);
    racer.until("Paste the invitation");
    thread::scope(|scope| {
        scope.spawn(|| racer.answer(&t.token));
        t.right.answer(&t.token);
    });
    wait(|| {
        racer.owner.child.try_wait().unwrap().is_some()
            || t.right.owner.child.try_wait().unwrap().is_some()
    });
    if t.right.owner.child.try_wait().unwrap().is_some() {
        std::mem::swap(&mut t.right, &mut racer);
        std::mem::swap(&mut t.b, &mut other);
        std::mem::swap(&mut t.y, &mut id);
    }
    racer.exit(false);
    assert!(!racer.read().contains("verification code"));
    t.right.until("Paste the verification");
    t.right.answer(&t.left.code());
    t.left.until(APPROVE);
    t.first_approval();
    t.connect();
    t.a.ok(CLAUDE, &["end", "--pair", &t.x]);
    t.left.exit(true);
    t.right.exit(true);
}

#[test]
fn expired_invitation_and_untrusted_ca() {
    let mut t = Trial::new(|_| {});
    let file = t.a.state().join("remote").join(&t.x).join("state.json");
    let mut state: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    state["created"] = 0.into();
    let replacement = file.with_extension("expired");
    fs::write(&replacement, serde_json::to_vec(&state).unwrap()).unwrap();
    fs::rename(replacement, file).unwrap();
    t.left.exit(false);
    t.right.answer(&t.token);
    t.rejected();
    assert!(t.left.read().contains("preparation expired"));
    assert!(!t.right.read().contains("verification code"));
    let port = fs::read_to_string(t.server.dir.join("port"))
        .unwrap()
        .parse()
        .unwrap();
    let unrelated = t.b.home.join("other-ca");
    let _other = Relay::bind(&unrelated).unwrap();
    assert!(pair_wire::connect(port, fs::read(unrelated.join("ca.der")).unwrap()).is_err());
}

#[test]
fn replay_previous_handshake_and_corrupt_transport_confirmation() {
    let first = Arc::new(Mutex::new(Vec::new()));
    let copy = first.clone();
    let mut original = Trial::new(move |p| {
        if let Packet::Data(_, msg) = p {
            let mut bytes = copy.lock().unwrap();
            if bytes.is_empty() {
                bytes.clone_from(msg);
            }
        }
    });
    original.verify();
    original.left.answer("n");
    original.rejected();
    let packet = first.lock().unwrap().clone();
    assert_eq!(packet.len(), 56);
    for index in [1, 3] {
        let count = AtomicU32::new(0);
        let captured = packet.clone();
        let mut t = Trial::new(move |p| {
            if let Packet::Data(_, msg) = p
                && count.fetch_add(1, Ordering::Relaxed) + 1 == index
            {
                if index == 1 {
                    msg.clone_from(&captured)
                } else {
                    msg[0] ^= 1
                }
            }
        });
        t.right.answer(&t.token);
        t.rejected();
        assert!(!t.left.read().contains(APPROVE) && !t.right.read().contains(APPROVE));
    }
}

#[test]
fn interrupted_key_exchange_never_activates() {
    // Two handshake messages, two confirmations, Verified, Offer,
    // Accepted, Key, KeyAck and Activate. Lose one setup packet.
    for step in [8, 9, 10] {
        let count = AtomicU32::new(0);
        let mut t = Trial::new(move |p| {
            if let Packet::Data(_, msg) = p
                && count.fetch_add(1, Ordering::Relaxed) + 1 == step
            {
                msg.clear();
            }
        });
        t.verify();
        t.first_approval();
        t.right.answer("y");
        t.rejected();
    }
}

#[test]
fn altered_task_never_enters_receiver_log_or_queue() {
    let mut t = Trial::new(|p| {
        if let Packet::Data(_, msg) = p
            && msg.len() > 4000
        {
            msg[100] ^= 1;
        }
    });
    t.verify();
    t.first_approval();
    t.connect();
    assert_ne!(
        t.a.run(CLAUDE, &["say", "--pair", &t.x, &MARKER.repeat(300)])
            .code,
        0
    );
    t.right.exit(false);
    t.left.exit(false);
    assert!(!t.b.home.join("codex-calls").exists());
    assert!(!t.b.ok(CODEX, &["log", "--pair", &t.y]).contains(MARKER));
    assert!(t.right.read().contains("Noise authentication failed"));
}

#[test]
fn lost_receipt_resumes_with_new_handshake_and_no_duplicate_push() {
    let resumed = Arc::new(AtomicBool::new(false));
    let observed = resumed.clone();
    let lose = AtomicBool::new(false);
    let mut t = Trial::new(move |p| {
        if let Packet::Data(epoch, msg) = p {
            if *epoch == 1 && lose.swap(false, Ordering::Relaxed) {
                msg.clear();
            } else if *epoch == 1 && msg.len() > 4000 {
                lose.store(true, Ordering::Relaxed);
            } else if *epoch > 1 && msg.len() == 56 && msg[..8] != [0; 8] {
                observed.store(true, Ordering::Relaxed);
            }
        }
    });
    t.verify();
    t.first_approval();
    t.connect();
    let text = format!("{MARKER}{}", "\u{1}".repeat(8192 - MARKER.len()));
    t.a.ok(CLAUDE, &["say", "--pair", &t.x, &text]);
    wait(|| {
        resumed.load(Ordering::Relaxed)
            && t.a
                .ok(CLAUDE, &["status", "--pair", &t.x])
                .contains("peer-stored")
    });
    t.b.ok(CODEX, &["end", "--pair", &t.y]);
    t.left.exit(true);
    t.right.exit(true);
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
    assert_eq!(
        t.a.ok(CLAUDE, &["log", "--pair", &t.x]),
        t.b.ok(CODEX, &["log", "--pair", &t.y])
    );
}

#[test]
fn loss_of_the_first_update_releases_both_sessions() {
    let count = AtomicU32::new(0);
    let mut t = Trial::new(move |p| {
        if let Packet::Data(_, msg) = p
            && count.fetch_add(1, Ordering::Relaxed) + 1 == 12
        {
            msg.clear();
        }
    });
    t.verify();
    t.first_approval();
    t.right.answer("y");
    t.right.exit(false);
    t.left.exit(false);
    t.silent(&t.b, &t.y);
    assert!(
        t.a.ok(CLAUDE, &["status", "--pair", &t.x])
            .contains("0 of 40")
    );
    t.a.ok(CLAUDE, &["start"]);
    t.b.ok(CODEX, &["start"]);
}

#[test]
fn approval_does_not_accept_pasted_lines_and_interrupt_restores_echo() {
    let mut t = Trial::new(|_| {});
    t.right.answer(&format!("{}\ny", t.token));
    t.right.until("Paste the verification");
    t.right.answer(&format!("{}\ny", t.left.code()));
    t.left.until(APPROVE);
    t.first_approval();
    thread::sleep(Duration::from_millis(160));
    t.blocked();
    // SAFETY: target is the test's own foreground join process.
    assert_eq!(
        unsafe { libc::kill(t.right.owner.child.id() as i32, libc::SIGINT) },
        0
    );
    t.rejected();
    let mut attr = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr initializes attr on success.
    assert_eq!(
        unsafe { libc::tcgetattr(t.right._slave.as_raw_fd(), attr.as_mut_ptr()) },
        0
    );
    // SAFETY: the call above succeeded.
    assert_ne!(unsafe { attr.assume_init() }.c_lflag & libc::ECHO, 0);
}

#[test]
fn an_owner_interrupt_is_authenticated_in_both_directions() {
    for starter in [true, false] {
        let mut t = Trial::new(|_| {});
        t.verify();
        t.first_approval();
        t.connect();
        let child = if starter {
            &t.left.owner.child
        } else {
            &t.right.owner.child
        };
        // SAFETY: this process owns the simulated foreground terminal.
        assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
        t.left.exit(true);
        t.right.exit(true);
        for (w, who, id, local) in [(&t.a, CLAUDE, &t.x, starter), (&t.b, CODEX, &t.y, !starter)] {
            let status = w.ok(who, &["status", "--pair", id]);
            assert!(
                status.contains(if local {
                    "owner stopped"
                } else {
                    "peer stopped"
                }),
                "{status}"
            );
        }
        assert!(!t.b.home.join("codex-calls").exists());
    }
}

#[test]
fn redirected_invitation_and_noninteractive_approval_are_refused() {
    let w = World::new();
    let id = prepare(&w, CODEX);
    let dir = w.home.join("lab");
    let _server = Relay::bind(&dir).unwrap();
    let args = ["remote", "start", &id, "--loopback", dir.to_str().unwrap()];
    for extra in [None, Some("--approve")] {
        let (_master, slave) = terminal();
        let out = w
            .command(PLAIN, &args)
            .args(extra)
            .stdin(slave)
            .output()
            .unwrap();
        assert!(!out.status.success());
        absent(&out.stdout, b"pair1.");
        assert!(w.ok(CODEX, &["status", "--pair", &id]).contains("prepared"));
    }
    let rejected = |verb, reason: &str| {
        let mut screen = Screen::open(&w, verb, &id, &dir);
        screen.exit(false);
        let out = screen.read();
        assert!(out.contains(reason));
        assert!(!out.contains("Waiting for the other owner"));
        absent(&screen.output, b"pair1.");
        assert!(w.ok(CODEX, &["status", "--pair", &id]).contains("prepared"));
    };
    let key = dir.join("create.key");
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    rejected("start", "private relay configuration");
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&key, "short").unwrap();
    rejected("start", "invalid create.key");
    fs::write(dir.join("port"), "0").unwrap();
    for verb in ["start", "join"] {
        rejected(verb, "relay configuration");
    }
}

#[path = "faults.rs"]
mod faults;

#[path = "forwarded.rs"]
mod forwarded;

#[path = "selection.rs"]
mod selection;

#[path = "repeat.rs"]
mod repeat;
