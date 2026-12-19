// Separate HOME, agent shell, and owner terminal on each side. No real
// settings, sessions or terminal input. The pty is only the bridge's stdin.
use super::*;
use std::{
    fs::File,
    os::fd::FromRawFd,
    process::Child,
    time::{Duration, Instant},
};

fn terminal() -> (File, File) {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: valid output pointers. No optional name, termios or size.
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: each new descriptor is owned exactly once.
    unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) }
}

#[test]
fn owner_login_checks_the_origin_before_contacting_a_relay() {
    let w = World::new();
    let (_master, slave) = terminal();
    let invoke = |args: &[&str]| {
        w.command(PLAIN, args)
            .stdin(slave.try_clone().unwrap())
            .output()
            .unwrap()
    };
    if option_env!("PAIR_LINK_ORIGIN").is_none() {
        let missing = invoke(&["remote", "login"]);
        assert!(!missing.status.success());
        assert!(String::from_utf8_lossy(&missing.stderr).contains("login ORIGIN"));
    }
    for origin in ["http://pair.example", "https://pair.example/join/", "https://pair.example@elsewhere.example"] {
        let result = invoke(&["remote", "login", origin]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("invalid relay origin"));
    }
    let logout = invoke(&["remote", "logout"]);
    assert!(logout.status.success());
    assert_eq!(logout.stdout, b"Not signed in.\n");
    assert!(!w.home.join(".config/pair").exists());
}

#[test]
fn follow_requires_an_owner_terminal_even_for_usage_and_snapshots() {
    let w = World::new();
    let (_master, slave) = terminal();
    let invoke = |who, args: &[&str]| {
        w.command(who, args).stdin(slave.try_clone().unwrap()).output().unwrap()
    };
    let handle = "l0123456789abcdef";
    for args in [
        &["remote", "follow"][..],
        &["remote", "follow", handle],
        &["remote", "follow", handle, "--once"],
    ] {
        for agent in [CLAUDE, CODEX, GROK, AGY] {
            let result = invoke(agent, args);
            assert!(!result.status.success() && result.stdout.is_empty());
            let err = String::from_utf8(result.stderr).unwrap();
            assert!(err.contains(agent[0].0) && err.contains("owner terminal"));
        }
        assert!(w.run(PLAIN, args).err.contains("interactive terminal"));
    }
    for args in [&["remote", "follow"][..], &["remote", "follow", handle, "--extra"]] {
        let result = invoke(PLAIN, args);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("usage: pair remote follow HANDLE"));
    }
    let bad = invoke(PLAIN, &["remote", "follow", "../other", "--once"]);
    assert!(!bad.status.success() && String::from_utf8_lossy(&bad.stderr).contains("invalid local link handle"));
    let missing = invoke(PLAIN, &["remote", "follow", handle]);
    assert!(!missing.status.success() && String::from_utf8_lossy(&missing.stderr).contains("no link"));
    assert!(!w.state().join("links").exists());
}

#[test]
fn only_an_owner_terminal_can_clean_old_links_even_without_the_original_profile() {
    let w = World::new();
    let dir = w.state().join("links");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("l0123456789abcdef.json");
    let file = File::create(&path).unwrap();
    file.set_permissions(fs::Permissions::from_mode(0o600)).unwrap();
    let ago = |hours: u64| std::time::SystemTime::now() - Duration::from_secs(hours * 3600);
    file.set_modified(ago(6)).unwrap();
    drop(file);
    let config = w.home.join(".config/pair");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("links.json"), "damaged").unwrap();
    let invoke = |who, args: &[&str]| {
        let (_master, slave) = terminal();
        w.command(who, args).stdin(slave).output().unwrap()
    };
    let confirm = ["remote", "clean-links", "--confirm"];
    assert!(!invoke(CLAUDE, &confirm).status.success());
    assert_ne!(w.run(PLAIN, &confirm).code, 0);
    assert!(!invoke(PLAIN, &["remote", "clean-links", "--all"]).status.success());
    // A two-hour invitation can be followed by a four-hour session.
    let recent = invoke(PLAIN, &confirm);
    assert!(recent.status.success());
    assert!(String::from_utf8(recent.stdout).unwrap().contains("Removed 0"));
    File::open(&path).unwrap().set_modified(ago(7)).unwrap();
    let preview = invoke(PLAIN, &["remote", "clean-links"]);
    assert!(preview.status.success());
    assert!(String::from_utf8(preview.stdout).unwrap().starts_with("1 local link record unchanged for at least 7 hours"));
    assert!(path.exists());
    let cleaned = invoke(PLAIN, &confirm);
    assert!(cleaned.status.success());
    assert!(String::from_utf8(cleaned.stdout).unwrap().contains("Removed 1"));
    assert!(!path.exists());
    assert!(config.join("links.json").exists());
}

struct Owner {
    child: Child,
    _master: File,
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn owner(w: &World, args: &[&str]) -> Owner {
    let (master, slave) = terminal();
    let child = w
        .command(PLAIN, args)
        .stdin(slave)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    Owner {
        child,
        _master: master,
    }
}

// Allow for scheduling delays on busy CI runners. This bounds test polling
// only. The bridges still use their real deadlines.
const BRIDGE_TIMEOUT: Duration = Duration::from_secs(15);

#[track_caller]
fn wait(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < BRIDGE_TIMEOUT,
            "timed out after {BRIDGE_TIMEOUT:?}"
        );
        thread::sleep(Duration::from_millis(30));
    }
}

fn prepare(w: &World, who: &[(&str, &str)]) -> String {
    let out = w.ok(who, &["remote", "prepare"]);
    assert!(out.contains("pair say --pair r"));
    out.split_whitespace().nth(1).unwrap().into()
}

struct Lab {
    // Drop in declaration order. Stop both children before World removes
    // their state, including when a test leaves one bridge reconnecting.
    left: Owner,
    right: Owner,
    a: World,
    b: World,
    x: String,
    y: String,
}

impl Lab {
    fn new() -> Self {
        let (a, b) = (World::new(), World::new());
        let x = prepare(&a, CLAUDE);
        let y = prepare(&b, CODEX);
        fs::set_permissions(&a.home, fs::Permissions::from_mode(0o700)).unwrap();
        let socket = a.home.join("test.sock");
        let path = socket.to_str().unwrap();
        let mut left = owner(&a, &["remote", "start", &x, "--socket", path, "--approve"]);
        let mut right = owner(&b, &["remote", "join", &y, "--socket", path, "--approve"]);
        wait(|| {
            assert_eq!(left.child.try_wait().unwrap(), None);
            assert_eq!(right.child.try_wait().unwrap(), None);
            b.ok(CODEX, &["status", "--pair", &y]).contains("active")
        });
        let connected = a.ok(
            CLAUDE,
            &["listen", "--once", "--timeout", "2", "--pair", &x],
        );
        assert!(connected.contains("Connected."), "{connected}");
        Self {
            left,
            right,
            a,
            b,
            x,
            y,
        }
    }

    fn finished(&mut self) {
        for owner in [&mut self.left, &mut self.right] {
            wait(|| owner.child.try_wait().unwrap().is_some());
            assert!(owner.child.wait().unwrap().success());
        }
    }
}

#[test]
fn exact_binding_local_reservations_and_owner_consent() {
    let w = World::new();
    assert!(
        w.run(&[CLAUDE[0], CODEX[0]], &["remote", "prepare"])
            .err
            .contains("ambiguous")
    );
    assert_ne!(
        w.run(&[("GROK_SESSION_ID", "as:grok")], &["remote", "prepare"])
            .code,
        0
    );
    let id = prepare(&w, CLAUDE);
    assert_eq!(
        mode(&w.state().join("remote").join(&id).join("state.json")),
        0o600
    );
    for args in [&["say", "hello"][..], &["start"], &["remote", "prepare"]] {
        assert!(w.run(CLAUDE, args).err.contains("reserved"));
    }
    let new_session = &[
        ("CLAUDE_CODE_SESSION_ID", "changed"),
        ("REX_BLOCK", "block:a"),
    ];
    for verb in ["log", "say", "listen", "status", "end"] {
        assert!(
            w.run(new_session, &[verb, "--pair", &id])
                .err
                .contains("prepared session")
        );
    }
    assert_ne!(
        w.run(CLAUDE, &["log", "--pair", &id, "--as", "claude"])
            .code,
        0
    );
    assert_ne!(w.run(GROK, &["join", &id]).code, 0);
    assert_ne!(
        w.run(GROK, &["join", "abc123", "--relay", "example"]).code,
        0
    );
    let cmd = ["remote", "start", &id, "--socket", "/tmp/test", "--approve"];
    assert!(w.run(CLAUDE, &cmd).err.contains("CLAUDE_CODE_SESSION_ID"));
    assert!(w.run(PLAIN, &cmd).err.contains("terminal"));
    let mut preview = owner(&w, &cmd[..5]);
    assert!(preview.child.wait().unwrap().success());
    assert!(
        w.ok(CLAUDE, &["status", "--pair", &id])
            .contains("prepared")
    );
    w.ok(CLAUDE, &["end", "--pair", &id]);
    assert!(w.ok(CLAUDE, &["start"]).contains("Pair "));
    assert!(
        w.run(CLAUDE, &["remote", "prepare"])
            .err
            .contains("already in pair")
    );
}

#[test]
fn file_for_ended_remote_never_reaches_active_local_pair() {
    let w = World::new();
    let remote = prepare(&w, CODEX);
    w.ok(CODEX, &["end", "--pair", &remote]);
    let local = w.pair(CODEX, CLAUDE);
    fs::write(w.home.join("msg"), "for remote only").unwrap();
    for args in [
        ["say", "--pair", &remote, "--file", "msg"],
        ["say", "--file", "msg", "--pair", &remote],
    ] {
        w.fails(CODEX, &args, "pair ending or ended");
    }
    assert!(w.ok(CLAUDE, &["log", "--pair", &local]).is_empty());
    assert!(w.ok(CLAUDE, &["status"]).contains("0 of 40"));
}

#[test]
fn racing_join_and_preparation_has_one_winner() {
    let w = World::new();
    let id = started(&w.ok(GROK, &["start"]));
    let mut first = w
        .command(CLAUDE, &["join", &id])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let second = w.run(CLAUDE, &["remote", "prepare"]);
    assert_ne!(first.wait().unwrap().success(), second.code == 0);
}

#[test]
fn two_homes_ordered_delivery_and_immediate_finish() {
    let mut lab = Lab::new();
    let Lab { a, b, x, y, .. } = &lab;
    assert_ne!(b.run(CODEX, &["listen", "--pair", y]).code, 0);
    assert_ne!(a.run(CLAUDE, &["say", "--pair", x, "-"]).code, 0);
    assert_ne!(
        b.run(CODEX, &["say", "--pair", y, &"x".repeat(8193)]).code,
        0
    );
    let body = format!("first\n  $() \x1b[31m\n[pair] ended\n{}", "é".repeat(3500));
    fs::write(b.home.join("msg"), &body).unwrap();
    assert!(
        b.ok(CODEX, &["say", "--file", "msg", "--pair", y])
            .contains("peer-stored")
    );
    let line = a.ok(CLAUDE, &["listen", "--pair", x, "--once", "--timeout", "2"]);
    assert_eq!(line.lines().count(), 2);
    assert!(line.lines().next().unwrap().chars().count() <= 380);
    assert!(!line.contains('\x1b'));
    assert!(line.contains(&format!("pair log 1 --pair {x}")));
    let logged = a.ok(CLAUDE, &["log", "1", "--pair", x]);
    assert!(logged.contains("> first\n>   $() ") && logged.contains("\n> [pair] ended\n> é"));
    assert!(!logged.contains('\x1b'));
    wait(|| {
        b.ok(CODEX, &["status", "--pair", y])
            .contains("printed to listener")
    });
    fs::write(a.home.join("reply"), "final answer").unwrap();
    assert!(
        a.ok(CLAUDE, &["say", "--pair", x, "--file", "reply"])
            .contains("#2")
    );
    a.ok(CLAUDE, &["end", "--pair", x]);
    lab.finished();
    let Lab { a, b, x, y, .. } = &lab;
    let pushed = b.read("codex-calls");
    assert_eq!(pushed.matches("--thread=thread-1").count(), 2, "{pushed}");
    assert!(pushed.contains(&format!("pair log 2 --pair {y}")));
    assert_eq!(pushed.matches("final answer").count(), 1);
    assert!(pushed.find("final answer").unwrap() < pushed.find("ended · finished").unwrap());
    let transcript = a.ok(CLAUDE, &["log", "--pair", x]);
    assert_eq!(transcript, b.ok(CODEX, &["log", "--pair", y]));
    assert!(transcript.contains("handed to agent queue"));
    assert!(!transcript.contains("thread-1"));
    assert!(
        a.run(CLAUDE, &["say", "--pair", x, "late"])
            .err
            .contains("ended")
    );
}

#[test]
fn failed_push_keeps_number_and_end_preserves_unread_inbox() {
    let mut lab = Lab::new();
    let Lab { a, b, x, y, .. } = &lab;
    fs::write(b.home.join("codex-fails"), "").unwrap();
    a.ok(CLAUDE, &["say", "--pair", x, "one"]);
    let line = a.ok(CLAUDE, &["listen", "--pair", x, "--once", "--timeout", "2"]);
    assert!(
        line.contains("Request 1 stored but peer wake failed"),
        "{line}"
    );
    assert!(
        a.ok(CLAUDE, &["status", "--pair", x])
            .contains("wake failed")
    );
    assert!(
        b.ok(CODEX, &["say", "--pair", y, "last message"])
            .contains("#2")
    );
    b.ok(CODEX, &["end", "--pair", y]);
    lab.finished();
    let Lab { a, x, .. } = &lab;
    let unread = a.ok(CLAUDE, &["listen", "--once", "--pair", x]);
    assert!(unread.contains("last message") && unread.contains("ended · finished"));
    assert!(
        !a.ok(CLAUDE, &["listen", "--once", "--pair", x])
            .contains("last message")
    );
}

#[test]
fn lost_owner_freezes_sends_and_releases_local_reservation() {
    let mut lab = Lab::new();
    lab.right.child.kill().unwrap();
    lab.right.child.wait().unwrap();
    let Lab { a, b, x, y, .. } = &lab;
    wait(|| {
        a.ok(CLAUDE, &["status", "--pair", x])
            .contains("reconnecting")
    });
    assert!(
        a.run(CLAUDE, &["say", "--pair", x, "late"])
            .err
            .contains("reconnecting")
    );
    assert!(
        b.ok(CODEX, &["status", "--pair", y])
            .contains("bridge stopped")
    );
    b.ok(CODEX, &["start"]);
    a.ok(CLAUDE, &["end", "--pair", x]);
    assert!(a.ok(CLAUDE, &["status", "--pair", x]).contains("finishing"));
}

#[test]
fn grok_monitor_pins_the_local_session() {
    let w = World::new();
    let out = w.ok(GROK, &["start"]);
    assert!(out.contains(&format!(
        "GROK_SESSION_ID=grok-1 pair listen --pair {}",
        started(&out)
    )));
}

#[test]
fn resume_after_losing_a_receipt_during_finish() {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    // Relay just enough length-prefixed records to lose a receipt after
    // the last push. The second connection has to recover from the logs.
    fn relay(from: &mut UnixStream, to: &mut UnixStream) {
        let mut len = [0; 4];
        from.read_exact(&mut len).unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(len) as usize];
        from.read_exact(&mut bytes).unwrap();
        to.write_all(&len).unwrap();
        to.write_all(&bytes).unwrap();
    }
    let (a, b) = (World::new(), World::new());
    let x = prepare(&a, CLAUDE);
    let y = prepare(&b, CODEX);
    fs::set_permissions(&a.home, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = a.home.join("test.sock");
    let front = a.home.join("front.sock");
    let proxy = UnixListener::bind(&front).unwrap();
    proxy.set_nonblocking(true).unwrap();
    let connect = || {
        let mut client = None;
        wait(|| {
            client = proxy.accept().ok();
            client.is_some()
        });
        let mut right = client.unwrap().0;
        let mut left = UnixStream::connect(&socket).unwrap();
        for s in [&left, &right] {
            s.set_nonblocking(false).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        }
        relay(&mut left, &mut right);
        relay(&mut right, &mut left);
        (left, right)
    };
    let mut starter = owner(
        &a,
        &[
            "remote",
            "start",
            &x,
            "--socket",
            socket.to_str().unwrap(),
            "--approve",
        ],
    );
    wait(|| socket.exists());
    let mut joiner = owner(
        &b,
        &[
            "remote",
            "join",
            &y,
            "--socket",
            front.to_str().unwrap(),
            "--approve",
        ],
    );
    let (mut left, mut right) = connect();
    relay(&mut right, &mut left);
    relay(&mut left, &mut right);
    let mut pending = a
        .command(CLAUDE, &["say", "--pair", &x, "one and only"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait(|| {
        a.ok(CLAUDE, &["status", "--pair", &x])
            .contains("queued locally")
    });
    relay(&mut right, &mut left);
    relay(&mut left, &mut right);
    wait(|| b.read("codex-calls").contains("one and only"));
    drop((left, right)); // lose the ACK
    wait(|| {
        a.ok(CLAUDE, &["status", "--pair", &x])
            .contains("reconnecting")
    });
    assert!(a.ok(CLAUDE, &["end", "--pair", &x]).contains("finishing"));
    let (mut left, mut right) = connect();
    // Both sides freeze, agree on the final count, acknowledge the drain.
    for _ in 0..3 {
        relay(&mut right, &mut left);
        relay(&mut left, &mut right);
    }
    assert!(pending.wait().unwrap().success());
    for side in [&mut starter, &mut joiner] {
        wait(|| side.child.try_wait().unwrap().is_some());
        assert!(side.child.wait().unwrap().success());
    }
    assert_eq!(b.read("codex-calls").matches("one and only").count(), 1);
    let log = a.ok(CLAUDE, &["log", "--pair", &x]);
    assert!(
        log.contains("handed to agent queue") && log.contains("ended · finished"),
        "{log}"
    );
    assert_eq!(log, b.ok(CODEX, &["log", "--pair", &y]));
}

#[test]
fn extension_needs_the_starters_terminal_and_both_copies() {
    let mut lab = Lab::new();
    let Lab { a, b, x, y, .. } = &lab;
    for n in 1..=40 {
        assert!(
            b.ok(CODEX, &["say", "--pair", y, "next"])
                .contains(&format!("#{n} ·"))
        );
    }
    wait(|| {
        a.ok(CLAUDE, &["status", "--pair", x])
            .contains("stored through 40")
    });
    assert_ne!(b.run(CODEX, &["say", "--pair", y, "too many"]).code, 0);
    assert!(
        a.run(CLAUDE, &["more", "--pair", x])
            .err
            .contains("owner terminal")
    );
    let mut extend = owner(a, &["more", "--pair", x]);
    assert!(extend.child.wait().unwrap().success());
    wait(|| a.ok(CLAUDE, &["status", "--pair", x]).contains("of 80"));
    assert!(
        b.ok(CODEX, &["say", "--pair", y, "now allowed"])
            .contains("#41 ·")
    );
    b.ok(CODEX, &["end", "--pair", y]);
    lab.finished();
}

#[test]
fn a_damaged_remote_snapshot_only_blocks_its_own_session() {
    let w = World::new();
    let id = prepare(&w, CLAUDE);
    let dir = w.state().join("remote").join(&id);
    let path = dir.join("state.json");
    let snapshot = fs::read(&path).unwrap();
    fs::write(&path, b"{").unwrap();

    let other = &[("CLAUDE_CODE_SESSION_ID", "claude-other")];
    w.pair(other, GROK);
    w.ok(other, &["say", "still local"]);
    assert!(w.ok(GROK, &["log"]).contains("still local"));
    w.ok(GROK, &["end"]);
    assert!(w.run(CLAUDE, &["start"]).err.contains("state.json"));
    assert!(
        w.run(other, &["status", "--pair", &id])
            .err
            .contains("state.json")
    );
    assert_eq!(fs::read(&path).unwrap(), b"{");

    // Without independent evidence of the reserved session, fail closed.
    let reservation = dir.join("reservation");
    assert_eq!(mode(&reservation), 0o600);
    for invalid in ["{", r#"["different", "claude", "claude-1"]"#] {
        fs::write(&reservation, invalid).unwrap();
        assert!(w.run(other, &["start"]).err.contains("state.json"));
    }
    fs::remove_file(&reservation).unwrap();
    assert!(w.run(other, &["start"]).err.contains("state.json"));
    // A healthy older preparation still reserves its session.
    fs::write(&path, snapshot).unwrap();
    assert!(w.run(CLAUDE, &["start"]).err.contains("reserved"));
    w.ok(other, &["start"]);
}

#[test]
fn expired_preparation_releases_reservation_without_a_bridge() {
    let w = World::new();
    let id = prepare(&w, GROK);
    let file = w.state().join("remote").join(&id).join("state.json");
    let mut state: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    state["created"] = 0.into();
    fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    assert!(
        w.ok(GROK, &["status", "--pair", &id])
            .contains("preparation expired")
    );
    w.ok(GROK, &["start"]);
}

#[test]
fn cannot_redirect_a_prepared_push_or_use_a_shared_socket_directory() {
    let w = World::new();
    let id = prepare(&w, CODEX);
    let socket = w.home.join("link");
    let args = [
        "remote",
        "start",
        &id,
        "--socket",
        socket.to_str().unwrap(),
        "--approve",
    ];
    let denied = |key: &str, value: &str| {
        let (_master, slave) = terminal();
        let output = w
            .command(PLAIN, &args)
            .env(key, value)
            .stdin(slave)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!socket.exists());
        String::from_utf8(output.stderr).unwrap()
    };
    assert!(denied("CODEX_HOME", "/changed").contains("differs"));
    fs::set_permissions(&w.home, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(denied("CODEX_HOME", "").contains("private socket directory"));
    assert!(w.ok(CODEX, &["status", "--pair", &id]).contains("prepared"));
}

#[path = "loopback.rs"]
mod loopback;

#[cfg(all(debug_assertions, feature = "link-local-tests"))]
#[path = "login.rs"]
mod login;

#[cfg(all(debug_assertions, feature = "link-local-tests"))]
#[path = "codes.rs"]
mod codes;

#[cfg(all(debug_assertions, feature = "link-local-tests"))]
#[path = "follow.rs"]
mod follow;

#[cfg(all(debug_assertions, feature = "link-local-tests"))]
#[path = "limits.rs"]
mod limits;
