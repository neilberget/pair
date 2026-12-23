//! Interrupt real bridges while the relay can see only opaque packets.
//! Use the temporary homes' durable state to synchronize with the CLI.
use super::*;

impl Trial {
    fn active(hook: impl Fn(&mut Packet) + Sync + Send + 'static) -> Self {
        let mut t = Self::new(hook);
        t.verify();
        t.first_approval();
        t.connect();
        assert!(
            t.a.ok(
                CLAUDE,
                &["listen", "--once", "--timeout", "2", "--pair", &t.x]
            )
            .contains("Connected.")
        );
        t
    }

    fn finished(&mut self) {
        self.left.exit(true);
        self.right.exit(true);
        for (w, who, id) in [(&self.a, CLAUDE, &self.x), (&self.b, CODEX, &self.y)] {
            assert!(
                w.ok(who, &["status", "--pair", id])
                    .contains("ended · finished")
            );
        }
    }
}

pub(super) fn snapshot(w: &World, id: &str) -> serde_json::Value {
    let path = w.state().join("remote").join(id).join("state.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

pub(super) fn submit(w: &World, who: &[(&str, &str)], id: &str, text: &str) -> Child {
    w.command(who, &["say", "--pair", id, text])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn idle_heartbeat_detects_half_open_channel_despite_relay_pings() {
    use std::sync::mpsc;
    let enabled = Arc::new(AtomicBool::new(false));
    let silent = enabled.clone();
    let (tx, rx) = mpsc::channel();
    let mut t = Trial::active(move |p| {
        if silent.load(Ordering::Acquire) {
            match p {
                Packet::Data(1, _) => {
                    *p = Packet::Data(0, vec![]);
                    let _ = tx.send("heartbeat");
                }
                Packet::Resume(..) => {
                    let _ = tx.send("resume");
                }
                _ => {}
            }
        }
    });
    // Measure actual production deadlines. Only the encrypted channel
    // goes silent. The relay continues servicing control packets.
    let start = Instant::now();
    enabled.store(true, Ordering::Release);
    let next = || rx.recv_timeout(Duration::from_secs(23)).unwrap();
    assert_eq!(next(), "heartbeat");
    assert!(start.elapsed() >= Duration::from_secs(12));
    assert_eq!(next(), "resume");
    assert!(start.elapsed() >= Duration::from_secs(27));
    t.left.until("Disconnected.");
    t.right.until("Disconnected.");
    wait(|| {
        t.b.ok(CODEX, &["status", "--pair", &t.y])
            .contains("active")
    });
    assert!(
        t.b.ok(CODEX, &["say", "--pair", &t.y, MARKER])
            .contains("#1 ·")
    );
    t.a.ok(CLAUDE, &["end", "--pair", &t.x]);
    t.finished();
}

#[test]
fn lost_room_on_relay_restart_is_terminal() {
    let resumes = Arc::new(AtomicU32::new(0));
    let observed = resumes.clone();
    let mut t = Trial::active(move |p| {
        if matches!(p, Packet::Resume(..)) {
            observed.fetch_add(1, Ordering::Relaxed);
        }
    });
    t.a.ok(CLAUDE, &["say", "--pair", &t.x, MARKER]);
    t.server.restart();
    t.left.exit(false);
    t.right.exit(false);
    assert_eq!(resumes.load(Ordering::Relaxed), 2);
    for (w, who, id) in [(&t.a, CLAUDE, &t.x), (&t.b, CODEX, &t.y)] {
        let log = w.ok(who, &["log", "--pair", id]);
        assert!(log.contains("ended · room closed by relay"), "{log}");
        assert_eq!(log.matches(MARKER).count(), 1);
        w.ok(who, &["start"]);
    }
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
}

#[test]
fn interrupted_resume_does_not_poison_a_later_attempt() {
    let ticket = Arc::new(Mutex::new(None));
    let captured = ticket.clone();
    let attempts = Arc::new(Mutex::new(vec![]));
    let seen = attempts.clone();
    let mut t = Trial::active(move |p| {
        if let Packet::Resume(id, key) = p {
            *captured.lock().unwrap() = Some((*id, *key));
        }
        if let Packet::Data(epoch, msg) = p {
            if *epoch == 1 && msg.len() > 4000 {
                msg.clear();
            } else if *epoch > 1 && msg.len() == 56 {
                let generation = u64::from_be_bytes(msg[..8].try_into().unwrap());
                seen.lock().unwrap().push(generation);
                if *epoch == 2 {
                    // An unauthenticated attempt number cannot move the
                    // confirmed watermark, even if it claims the last u64.
                    msg[..8].fill(255);
                }
            }
        }
    });
    let text = format!("{MARKER}{}", "x".repeat(4096));
    t.a.ok(CLAUDE, &["say", "--pair", &t.x, &text]);
    wait(|| {
        t.a.ok(CLAUDE, &["status", "--pair", &t.x])
            .contains("peer-stored")
    });
    let generations = attempts.lock().unwrap().clone();
    assert!(generations.len() >= 2 && generations.windows(2).all(|w| w[0] < w[1]));
    // Replaying a real ticket on a second socket must not replace the
    // live peer. Complete the pair on its original attachment afterwards.
    let (room, key) = ticket.lock().unwrap().unwrap();
    let port = fs::read_to_string(t.server.dir.join("port"))
        .unwrap()
        .parse()
        .unwrap();
    let ca = fs::read(t.server.dir.join("ca.der")).unwrap();
    let mut client = pair_wire::connect(port, ca).unwrap();
    pair_wire::send(&mut client, Packet::Resume(room, key)).unwrap();
    wait(|| match pair_wire::read(&mut client, &mut false).unwrap() {
        Some(Packet::Busy) => true,
        None => false,
        _ => panic!("duplicate resume displaced a live connection"),
    });
    assert!(
        t.b.ok(CODEX, &["say", "--pair", &t.y, "still connected"])
            .contains("#2 ·")
    );
    t.b.ok(CODEX, &["end", "--pair", &t.y]);
    t.finished();
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
    assert_eq!(
        t.b.ok(CODEX, &["log", "--pair", &t.y])
            .matches(&text)
            .count(),
        1
    );
}

// Stop only the child we spawned, and never leave it holding the snapshot
// lock. The test can now stage two commands at exactly the same boundary.
// Do not hold the lock meanwhile: macOS gives it to a child that was waiting
// for it even after that child has stopped, and every later command hangs.
pub(super) fn suspend(screen: &Screen, w: &World, id: &str) {
    let path = w.state().join("remote").join(id).join("lock");
    let pid = screen.owner.child.id() as libc::pid_t;
    wait(|| {
        let mut status = 0;
        // SAFETY: unreaped child, valid status pointer, wait for its stop event.
        unsafe {
            assert_eq!(libc::kill(pid, libc::SIGSTOP), 0);
            assert_eq!(libc::waitpid(pid, &mut status, libc::WUNTRACED), pid);
        }
        assert!(libc::WIFSTOPPED(status));
        let free = File::open(&path).unwrap().try_lock().is_ok();
        if !free {
            // It stopped inside an update. Let it finish and try again.
            resume(screen);
        }
        free
    });
}

pub(super) fn resume(screen: &Screen) {
    // SAFETY: only our stopped and unreaped child can have this PID.
    assert_eq!(
        unsafe { libc::kill(screen.owner.child.id() as libc::pid_t, libc::SIGCONT) },
        0
    );
}

#[test]
fn sleep_through_expiry_stops_both_sides_before_pending_work() {
    let mut t = Trial::active(|_| {});
    suspend(&t.left, &t.a, &t.x);
    suspend(&t.right, &t.b, &t.y);
    let send = submit(&t.a, CLAUDE, &t.x, MARKER);
    wait(|| snapshot(&t.a, &t.x)["chat"]["pending"].is_object());
    // Advance both wall deadlines in the isolated homes without sleeping
    // for half an hour or changing the system clock.
    for (w, id) in [(&t.a, &t.x), (&t.b, &t.y)] {
        let dir = w.state().join("remote").join(id);
        let lock = File::open(dir.join("lock")).unwrap();
        lock.lock().unwrap();
        let mut state = snapshot(w, id);
        state["started"] = 0.into();
        fs::write(dir.join("state.json"), serde_json::to_vec(&state).unwrap()).unwrap();
    }
    resume(&t.left);
    resume(&t.right);
    t.left.exit(true);
    t.right.exit(true);
    let output = send.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("delivery unknown"));
    for (w, who, id) in [(&t.a, CLAUDE, &t.x), (&t.b, CODEX, &t.y)] {
        let log = w.ok(who, &["log", "--pair", id]);
        assert!(
            log.contains("ended · expired") && !log.contains(MARKER),
            "{log}"
        );
        w.ok(who, &["start"]);
    }
    assert!(!t.b.home.join("codex-calls").exists());
}

#[test]
fn competing_fortieth_sends_and_lost_extension_acknowledgment() {
    use std::sync::OnceLock;
    let path = Arc::new(OnceLock::<PathBuf>::new());
    let joiner = path.clone();
    let reconnect = Arc::new(AtomicBool::new(false));
    let allowed = reconnect.clone();
    let mut t = Trial::active(move |p| match p {
        Packet::Data(1, bytes) => {
            // The first record after the joiner saved the offer is its
            // acknowledgment. Cut the socket before forwarding it.
            if let Some(file) = joiner.get() {
                let state: serde_json::Value =
                    serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
                if state["chat"]["extended"] == true {
                    bytes.clear();
                }
            }
        }
        Packet::Resume(..) => wait(|| allowed.load(Ordering::Acquire)),
        _ => {}
    });
    let Trial { a, b, x, y, .. } = &t;
    let start = snapshot(a, x)["started"].clone();
    for number in 1..40 {
        assert!(
            b.ok(CODEX, &["say", "--pair", y, "turn"])
                .contains(&format!("#{number} ·"))
        );
    }
    wait(|| snapshot(a, x)["chat"]["peer_stored"] == 39);
    suspend(&t.left, a, x);
    let first = submit(a, CLAUDE, x, "winner");
    let second = submit(b, CODEX, y, "loser");
    wait(|| {
        snapshot(a, x)["chat"]["pending"].is_object()
            && snapshot(b, y)["chat"]["pending"].is_object()
    });
    resume(&t.left);
    let winner = first.wait_with_output().unwrap();
    assert!(winner.status.success() && String::from_utf8_lossy(&winner.stdout).contains("#40 ·"));
    let loser = second.wait_with_output().unwrap();
    assert!(!loser.status.success() && String::from_utf8_lossy(&loser.stderr).contains("rejected"));
    path.set(b.state().join("remote").join(y).join("state.json"))
        .unwrap();
    assert!(
        owner(a, &["more", "--pair", x])
            .child
            .wait()
            .unwrap()
            .success()
    );
    wait(|| snapshot(a, x)["lost"].is_number() && snapshot(b, y)["lost"].is_number());
    assert_eq!(snapshot(b, y)["chat"]["extended"], true);
    for (w, who, id) in [(a, CLAUDE, x), (b, CODEX, y)] {
        assert!(w.ok(who, &["status", "--pair", id]).contains("40 of 40"));
        assert!(
            w.run(who, &["say", "--pair", id, "early"])
                .err
                .contains("reconnecting")
        );
    }
    reconnect.store(true, Ordering::Release);
    wait(|| {
        snapshot(a, x)["chat"]["extension_confirmed"] == true
            && snapshot(b, y)["chat"]["extension_confirmed"] == true
    });
    assert!(
        b.ok(CODEX, &["say", "--pair", y, "allowed"])
            .contains("#41 ·")
    );
    let (_master, slave) = terminal();
    let repeat = a
        .command(PLAIN, &["more", "--pair", x])
        .stdin(slave)
        .output()
        .unwrap();
    assert!(
        !repeat.status.success() && String::from_utf8_lossy(&repeat.stderr).contains("extend once")
    );
    a.ok(CLAUDE, &["end", "--pair", x]);
    t.finished();
    for (w, who, id) in [(&t.a, CLAUDE, &t.x), (&t.b, CODEX, &t.y)] {
        let log = w.ok(who, &["log", "--pair", id]);
        assert_eq!(log.matches("> winner").count(), 1);
        assert_eq!(log.matches("> allowed").count(), 1);
        assert!(!log.contains("> loser") && !log.contains("> early"));
        assert_eq!(snapshot(w, id)["started"], start);
        assert!(w.ok(who, &["status", "--pair", id]).contains("41 of 80"));
    }
    assert_eq!(
        t.b.read("codex-calls").matches("Owner approved 80").count(),
        1
    );
}

fn crash(screen: &mut Screen) {
    screen.owner.child.kill().unwrap();
    assert!(!screen.owner.child.wait().unwrap().success());
}

#[test]
fn crash_before_storage_and_offline_end_leave_delivery_unknown() {
    let held = Arc::new(AtomicBool::new(false));
    let dropped = held.clone();
    let mut t = Trial::active(move |p| {
        if matches!(p, Packet::Data(_, msg) if msg.len() > 4000) {
            *p = Packet::Data(0, vec![]);
            dropped.store(true, Ordering::Release);
        }
    });
    let send = submit(&t.a, CLAUDE, &t.x, &MARKER.repeat(300));
    wait(|| held.load(Ordering::Acquire));
    crash(&mut t.right);
    let log = t.b.ok(CODEX, &["log", "--pair", &t.y]);
    assert!(log.contains("ended · bridge stopped") && !log.contains(MARKER));
    assert!(!t.b.home.join("codex-calls").exists());
    t.b.ok(CODEX, &["start"]);
    wait(|| snapshot(&t.a, &t.x)["lost"].is_number());
    let start = Instant::now();
    assert!(
        t.a.ok(CLAUDE, &["end", "--pair", &t.x])
            .contains("finishing")
    );
    assert!(
        t.a.run(CLAUDE, &["say", "--pair", &t.x, "late"])
            .err
            .contains("ending")
    );
    let pending = send.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&pending.stdout).contains("Do not resubmit"));
    // The original ten seconds for finish supersede five minutes of recovery.
    t.left.exit(true);
    assert!((8..14).contains(&start.elapsed().as_secs()));
    let log = t.a.ok(CLAUDE, &["log", "--pair", &t.x]);
    assert!(log.contains("ended · finish timed out"));
    assert!(log.contains("request 1 · delivery unknown"));
    t.a.ok(CLAUDE, &["start"]);
}

#[test]
fn a_slow_encrypted_queue_can_confirm_after_two_seconds() {
    let mut t = Trial::active(|_| {});
    t.b.script(
        "codex",
        r#"sleep 2.4
printf '%s\n' "$@" >> "$HOME/codex-calls""#,
    );
    t.a.ok(CLAUDE, &["say", "--pair", &t.x, MARKER]);
    wait(|| {
        t.a.ok(CLAUDE, &["status", "--pair", &t.x])
            .contains("handed to agent queue")
    });
    t.b.ok(CODEX, &["end", "--pair", &t.y]);
    t.finished();
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
    assert!(!t.right.read().contains("Disconnected."));
}

#[test]
fn timed_out_push_is_unconfirmed_and_never_repeated() {
    let mut t = Trial::active(|_| {});
    t.b.script(
        "codex",
        r#"printf '%s\n' "$@" >> "$HOME/codex-calls"
exec sleep 30"#,
    );
    let send = submit(&t.a, CLAUDE, &t.x, MARKER);
    t.right.until("Local queue timed out. Handoff unconfirmed");
    assert!(send.wait_with_output().unwrap().status.success());
    let notice = t.a.ok(
        CLAUDE,
        &["listen", "--once", "--timeout", "3", "--pair", &t.x],
    );
    assert!(notice.contains("Request 1 stored but peer wake unconfirmed. Do not resubmit."));
    t.b.ok(CODEX, &["end", "--pair", &t.y]);
    t.finished();
    for (w, who, id) in [(&t.a, CLAUDE, &t.x), (&t.b, CODEX, &t.y)] {
        let log = w.ok(who, &["log", "--pair", id]);
        assert!(log.contains("peer-stored · handoff unconfirmed"), "{log}");
        assert_eq!(log.matches(MARKER).count(), 1);
    }
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
}

#[test]
fn finishing_drains_the_last_message_even_if_both_queues_hang() {
    let mut t = Trial::with_starter(CODEX, |_| {});
    // The starter's warning queue may also stall. Snapshot when the
    // warning arrives so the ordering assertion doesn't depend on timing.
    t.a.script(
        "codex",
        r#"printf '%s\n' "$@" >> "$HOME/codex-calls"
case "$*" in
    *"wake unconfirmed"*)
        cp "$HOME"/.local/state/pair/remote/*/state.json "$HOME/at-warning"
        exec sleep 30 ;;
esac"#,
    );
    t.verify();
    t.first_approval();
    t.connect();
    wait(|| t.a.read("codex-calls").contains("Connected."));
    t.b.script(
        "codex",
        r#"printf '%s\n' "$@" >> "$HOME/codex-calls"
case "$*" in
    *first*) while [ ! -f "$HOME/release" ]; do sleep 0.02; done ;;
    *"ended · finished"*) exit 0 ;;
    *) exec sleep 30 ;;
esac"#,
    );
    // Hold the first wake until a busy send earns the joiner a readiness notice.
    let first = submit(&t.a, CODEX, &t.x, "first");
    wait(|| t.b.read("codex-calls").contains("first"));
    let mine = submit(&t.b, CODEX, &t.y, "mine");
    wait(|| snapshot(&t.b, &t.y)["chat"]["pending"].is_object());
    assert_ne!(t.b.run(CODEX, &["say", "--pair", &t.y, "refused"]).code, 0);
    fs::write(t.b.home.join("release"), "").unwrap();
    for send in [first, mine] {
        assert!(send.wait_with_output().unwrap().status.success());
    }
    wait(|| t.b.read("codex-calls").contains("Ready to send again."));

    // Neither the notice nor the last message's wake returns. Two full
    // five-second waits would exhaust the starter's entire finish window.
    let last = submit(&t.a, CODEX, &t.x, MARKER);
    wait(|| snapshot(&t.a, &t.x)["chat"]["pending"].is_object());
    t.a.ok(CODEX, &["end", "--pair", &t.x]);
    assert!(last.wait_with_output().unwrap().status.success());
    t.right.exit(true);
    t.left.exit(true);
    let at_warning: serde_json::Value = serde_json::from_str(&t.a.read("at-warning")).unwrap();
    assert_eq!(at_warning["ended"], "finished");
    for (w, id) in [(&t.a, &t.x), (&t.b, &t.y)] {
        let log = w.ok(CODEX, &["log", "--pair", id]);
        assert!(log.contains("ended · finished"), "{log}");
        assert_eq!(log.matches(MARKER).count(), 1);
        assert!(log.contains("peer-stored · handoff unconfirmed"), "{log}");
    }
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
    assert_eq!(t.a.read("codex-calls").matches("wake unconfirmed").count(), 1);
}

#[test]
fn interrupt_preempts_a_running_push() {
    let mut t = Trial::active(|_| {});
    t.b.script(
        "codex",
        r#": > "$HOME/entered"
exec sleep 30"#,
    );
    let send = submit(&t.a, CLAUDE, &t.x, MARKER);
    wait(|| t.b.home.join("entered").exists());
    let start = Instant::now();
    // SAFETY: signal only this test's unreaped foreground bridge.
    assert_eq!(
        unsafe { libc::kill(t.right.owner.child.id() as i32, libc::SIGINT) },
        0
    );
    t.right.exit(true);
    assert!(start.elapsed() < Duration::from_secs(2));
    t.left.exit(true);
    let _ = send.wait_with_output().unwrap();
    let log = t.b.ok(CODEX, &["log", "--pair", &t.y]);
    assert!(log.contains("handoff unconfirmed") && log.contains("owner stopped"));
    assert!(!t.b.home.join("codex-calls").exists());
}

#[test]
fn crash_on_either_side_of_the_push_keeps_an_unconfirmed_receipt() {
    for accepted in [false, true] {
        let mut t = Trial::active(|_| {});
        let record = if accepted {
            r#"printf '%s\n' "$@" >> "$HOME/codex-calls""#
        } else {
            ""
        };
        // The child has been invoked but has not returned a status. In
        // one run the queue has received the argument, in the other it
        // never will. A surviving process must never guess or retry.
        t.b.script(
            "codex",
            &format!(
                r#"{record}
: > "$HOME/entered"
for i in 1 2 3 4 5 6 7 8 9 10; do
    [ -e "$HOME/release" ] && break
    sleep 0.1
done
: > "$HOME/returned""#
            ),
        );
        let send = submit(&t.a, CLAUDE, &t.x, MARKER);
        wait(|| t.b.home.join("entered").exists());
        crash(&mut t.right);
        fs::write(t.b.home.join("release"), "").unwrap();
        wait(|| t.b.home.join("returned").exists());
        for _ in 0..2 {
            let log = t.b.ok(CODEX, &["log", "--pair", &t.y]);
            assert!(
                log.contains("ended · bridge stopped") && log.contains("handoff unconfirmed"),
                "{log}"
            );
            assert_eq!(log.matches(MARKER).count(), 1);
        }
        assert_eq!(
            t.b.read("codex-calls").matches(MARKER).count(),
            usize::from(accepted)
        );
        t.b.ok(CODEX, &["start"]);
        // The peer only has its own commit. It cannot infer a receipt.
        wait(|| snapshot(&t.a, &t.x)["lost"].is_number());
        crash(&mut t.left);
        assert!(
            String::from_utf8_lossy(&send.wait_with_output().unwrap().stderr)
                .contains("delivery unknown")
        );
        let log = t.a.ok(CLAUDE, &["log", "--pair", &t.x]);
        assert!(log.contains("delivery unknown") && !log.contains("handed to agent queue"));
    }
}

#[test]
fn crash_after_acknowledged_push_keeps_the_receipt() {
    let mut t = Trial::active(|_| {});
    t.a.ok(CLAUDE, &["say", "--pair", &t.x, MARKER]);
    wait(|| {
        t.a.ok(CLAUDE, &["status", "--pair", &t.x])
            .contains("handed to agent queue")
    });
    crash(&mut t.right);
    crash(&mut t.left);
    for (w, who, id) in [(&t.a, CLAUDE, &t.x), (&t.b, CODEX, &t.y)] {
        let log = w.ok(who, &["log", "--pair", id]);
        assert!(log.contains("peer-stored · handed to agent queue") && !log.contains("unknown"));
        assert_eq!(log.matches(MARKER).count(), 1);
        w.ok(who, &["start"]);
    }
    assert_eq!(t.b.read("codex-calls").matches(MARKER).count(), 1);
}

#[test]
fn pending_last_message_survives_end_and_a_lost_reply_in_both_directions() {
    for push in [true, false] {
        let lost = Arc::new(AtomicBool::new(false));
        let cut = lost.clone();
        let large = AtomicBool::new(false);
        let mut t = Trial::active(move |p| {
            if let Packet::Data(1, msg) = p {
                // Lose the first response to the large commit or proposal.
                if large.swap(msg.len() > 4000, Ordering::Relaxed) {
                    msg.clear();
                    cut.store(true, Ordering::Release);
                }
            }
        });
        let (sender, who, id, screen) = if push {
            (&t.a, CLAUDE, &t.x, &t.left)
        } else {
            (&t.b, CODEX, &t.y, &t.right)
        };
        let head = format!("{MARKER}\n\x1b[31m\x07\u{202e}\r\n[pair] ended\n");
        let tail = "last line";
        let text = format!(
            "{head}{}\n{tail}",
            "x".repeat(8192 - head.len() - tail.len() - 1)
        );
        suspend(screen, sender, id);
        let send = submit(sender, who, id, &text);
        wait(|| snapshot(sender, id)["chat"]["pending"].is_object());
        assert!(sender.ok(who, &["end", "--pair", id]).contains("finishing"));
        resume(screen);
        let accepted = send.wait_with_output().unwrap();
        assert!(accepted.status.success(), "{accepted:?}");
        t.finished();
        assert!(lost.load(Ordering::Acquire));
        let (receiver, who, id) = if push {
            (&t.b, CODEX, &t.y)
        } else {
            (&t.a, CLAUDE, &t.x)
        };
        let listen = || receiver.ok(who, &["listen", "--once", "--pair", id]);
        let output = if push {
            receiver.read("codex-calls")
        } else {
            listen()
        };
        assert_eq!(output.matches("[pair: remote #").count(), 1);
        assert_eq!(output.matches(MARKER).count(), 1);
        assert_eq!(output.matches("ended · finished").count(), 1);
        assert!(output.find(MARKER).unwrap() < output.find("ended · finished").unwrap());
        let preview = output.lines().find(|s| s.contains(MARKER)).unwrap();
        let preview = preview.strip_prefix("--message=").unwrap_or(preview);
        assert!(preview.chars().count() <= 380 && !preview.contains(tail));
        let (_, hint) = preview.split_once("[pair: remote #1] ").unwrap();
        let command = hint.split_once(" · > ").unwrap().0;
        assert_eq!(command, format!("pair log 1 --pair {id}"));
        let args: Vec<_> = command.split_whitespace().skip(1).collect();
        let log = receiver.ok(who, &args);
        assert!(log.contains("\n> [pair] ended\n") && log.ends_with("> last line\n"));
        for rendered in [preview, &log] {
            assert!(!rendered.contains(['\x1b', '\x07', '\r', '\u{202e}']));
            assert!(rendered.contains(r"\u{1b}[31m\u{7}\u{202e}"));
        }
        assert_eq!(
            snapshot(receiver, id)["chat"]["log"][0]["message"]["request"]["text"],
            text
        );
        if !push {
            assert!(!listen().contains(MARKER));
            assert!(log.contains("printed to listener"));
        } else {
            assert!(log.contains("handed to agent queue"));
        }
    }
}

#[test]
fn replayed_ciphertext_cannot_create_a_second_entry_or_wake() {
    let previous = Mutex::new(None);
    let mut t = Trial::active(move |packet| {
        if let Packet::Data(_, bytes) = packet
            && bytes.len() > 4000
        {
            let mut saved = previous.lock().unwrap();
            if let Some(first) = saved.take() {
                *bytes = first;
            } else {
                *saved = Some(bytes.clone());
            }
        }
    });
    let first = format!("{MARKER}{}", "x".repeat(4096));
    let second = "next".repeat(1024);
    assert!(
        t.a.ok(CLAUDE, &["say", "--pair", &t.x, &first])
            .contains("peer-stored")
    );
    assert_ne!(t.a.run(CLAUDE, &["say", "--pair", &t.x, &second]).code, 0);
    t.right.exit(false);
    t.left.exit(false);
    assert!(t.right.read().contains("Noise authentication failed"));
    let log = t.b.ok(CODEX, &["log", "--pair", &t.y]);
    assert_eq!(log.matches(&first).count(), 1);
    assert!(!log.contains(&second));
    assert_eq!(
        t.b.read("codex-calls").matches("[pair: remote #").count(),
        1
    );
}
