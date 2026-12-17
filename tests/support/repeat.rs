//! `--repeat`: the same two owner commands carry one pair after another. Each
//! round still needs its own invitation, code, handles and both approvals.
use super::*;
use std::collections::BTreeSet;

const WAITING: &str = "Waiting for this session";
const PASTE: &str = "Paste the invitation";

/// Both homes save the same relay under one name, as in a one-computer test.
fn repeating(joiner: &[(&str, &str)]) -> Trial {
    let (a, b) = (World::new(), World::new());
    let server = Server::new(&a, |_| {});
    let dir = server.dir.to_str().unwrap();
    for w in [&a, &b] {
        Screen::complete(w, &["remote", "save", "desk", "--loopback", dir], true);
    }
    open(a, b, server, joiner)
}

fn open(a: World, b: World, server: Server, joiner: &[(&str, &str)]) -> Trial {
    let (x, y) = (prepare(&a, CLAUDE), prepare(&b, joiner));
    let mut left = Screen::command(&a, &["remote", "start", "--via", "desk", "--repeat"]);
    let mut right = Screen::command(&b, &["remote", "join", &y, "--via", "desk", "--repeat"]);
    let token = left.invitation();
    right.until(PASTE);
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

fn handles(w: &World) -> BTreeSet<String> {
    fs::read_dir(w.state().join("remote"))
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn interrupt(screen: &Screen) {
    // SAFETY: this process owns the simulated foreground terminal.
    assert_eq!(
        unsafe { libc::kill(screen.owner.child.id() as i32, libc::SIGINT) },
        0
    );
}

fn prepare_again(w: &World, who: &[(&str, &str)], previous: &str) -> String {
    let out = w.ok(who, &["remote", "prepare", "--again", previous]);
    assert!(out.starts_with("Prepared r"), "{out}");
    out.split_whitespace().nth(1).unwrap().into()
}

/// Refused without leaving a handle that would hold the session.
#[track_caller]
fn not_again(w: &World, who: &[(&str, &str)], args: &[&str]) {
    let before = handles(w);
    let out = w.run(who, &[&["remote", "prepare", "--again"], args].concat());
    assert_ne!(out.code, 0, "{out:?}");
    assert_eq!(before, handles(w));
}

/// Long enough for several polls of the state folder.
fn settle() {
    thread::sleep(Duration::from_millis(400));
}

#[track_caller]
fn idle(screen: &mut Screen, prompt: &str) {
    screen.until(prompt);
    settle();
    assert!(!screen.read().contains("pair1."));
    assert!(screen.owner.child.try_wait().unwrap().is_none());
}

/// The session is free for a local pair while its owner command waits.
fn released(w: &World, who: &[(&str, &str)]) {
    w.ok(who, &["start"]);
    w.ok(who, &["end"]);
}

/// Connect, then drop what the terminals showed, so that a later match can
/// only be from the next round.
fn connect(t: &mut Trial) -> String {
    t.first_approval();
    t.connect();
    let code = t.left.code();
    t.left.output.clear();
    t.right.output.clear();
    code
}

/// One full conversation that leaves both owner commands running. Returns the
/// verification code and the transcript.
fn round(t: &mut Trial, task: &str, reply: &str) -> (String, String) {
    let before = handles(&t.b);
    t.right.answer(&t.token);
    t.right.until("Paste the verification");
    let rejoined = !before.contains(&t.y);
    if rejoined {
        // Nobody prepared the joiner again. The invitation made its handle.
        let new: Vec<_> = handles(&t.b).difference(&before).cloned().collect();
        assert_eq!(new.len(), 1, "{new:?}");
        t.y.clone_from(&new[0]);
        let out = t.right.read();
        assert!(out.contains(&format!("Joiner · {}", t.y)) && out.contains("thread-1"));
    }
    t.blocked();
    t.right.answer(&t.left.code());
    t.right.until("Verification matched");
    t.left.until(APPROVE);
    t.blocked();
    let code = connect(t);

    let (a, b, x, y) = (&t.a, &t.b, &t.x, &t.y);
    // A new budget each time, with nothing carried over.
    for (w, who, id) in [(a, CLAUDE, x), (b, CODEX, y)] {
        assert!(w.ok(who, &["status", "--pair", id]).contains("0 of 40"));
    }
    assert!(a.ok(CLAUDE, &["say", "--pair", x, task]).contains("#1"));
    wait(|| b.read("codex-calls").contains(task));
    assert!(b.ok(CODEX, &["say", "--pair", y, reply]).contains("#2"));
    let heard = a.ok(CLAUDE, &["listen", "--once", "--timeout", "2", "--pair", x]);
    assert!(heard.contains(reply), "{heard}");
    a.ok(CLAUDE, &["end", "--pair", x]);
    idle(&mut t.left, WAITING);
    let next = format!("pair remote prepare --again {}", t.x);
    assert!(t.left.read().contains(&next));
    idle(&mut t.right, PASTE);

    let log = t.a.ok(CLAUDE, &["log", "--pair", &t.x]);
    assert_eq!(log, t.b.ok(CODEX, &["log", "--pair", &t.y]));
    assert!(log.contains(task) && log.contains(reply) && log.contains("ended · finished"));
    let pushed = t.b.read("codex-calls");
    assert_eq!(pushed.matches(task).count(), 1);
    // An agent that did not prepare must be told how to answer, once.
    let hint = format!("Reply with pair say --pair {} ", t.y);
    assert_eq!(
        pushed.matches(&hint).count(),
        usize::from(rejoined),
        "{pushed}"
    );
    // Reset only the fake queue recorder, so any later wake is an early one.
    fs::remove_file(t.b.home.join("codex-calls")).unwrap();
    (code, log)
}

/// The starter's agent prepares again, and its owner command picks that up.
fn again(t: &mut Trial) {
    t.x = prepare_again(&t.a, CLAUDE, &t.x);
    let token = t.left.invitation();
    assert!(t.left.read().contains(&t.x));
    assert!(token != t.token);
    t.token = token;
    t.y.clear();
}

#[test]
fn the_same_owner_commands_carry_two_separate_pairs_over_a_forward() {
    let (a, b) = (World::new(), World::new());
    let server = Server::new(&a, |_| {});
    let relay = a.read("relay/port").parse().unwrap();
    let trust = forwarded::trust(&b, &server.dir);
    forwarded::with_forward(relay, |port, _| {
        let dir = server.dir.to_str().unwrap();
        Screen::complete(&a, &["remote", "save", "desk", "--loopback", dir], true);
        let ca = trust.to_str().unwrap();
        Screen::complete(
            &b,
            &["remote", "save", "desk", "--forwarded", ca, port],
            true,
        );
        two_rounds(open(a, b, server, CODEX));
    });
}

fn two_rounds(mut t: Trial) {
    let pids = [t.left.owner.child.id(), t.right.owner.child.id()];
    let (x, y, token) = (t.x.clone(), t.y.clone(), t.token.clone());
    let (code, log) = round(&mut t, "first task", "first reply");

    // Idle: no new handle, no wake, and both sessions are free.
    assert_eq!(handles(&t.a).len(), 1);
    assert_eq!(handles(&t.b).len(), 1);
    released(&t.a, CLAUDE);
    released(&t.b, CODEX);

    // Ordinary preparations, even by the same session, are for other pairs.
    let other: &[(&str, &str)] = &[("CLAUDE_CODE_SESSION_ID", "claude-2")];
    let ignored = [(GROK, prepare(&t.a, GROK)), (other, prepare(&t.a, other))];
    let plain = prepare(&t.a, CLAUDE);
    idle(&mut t.left, WAITING);
    let status = t.a.ok(CLAUDE, &["status", "--pair", &plain]);
    assert!(status.contains("prepared"), "{status}");
    t.a.ok(CLAUDE, &["end", "--pair", &plain]);

    // Only the same session in the same folder may name the finished pair.
    for (who, args) in [
        (GROK, &[x.as_str()][..]),
        (other, &[&x]),
        (CLAUDE, &[]),
        (CLAUDE, &[&plain]),
        (CLAUDE, &["r000000"]),
        (CLAUDE, &["../outside"]),
        (CLAUDE, &[&x, &x]),
    ] {
        not_again(&t.a, who, args);
    }
    let before = handles(&t.a);
    let elsewhere = t.a.home.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let out =
        t.a.command(CLAUDE, &["remote", "prepare", "--again", &x])
            .current_dir(&elsewhere)
            .output()
            .unwrap();
    assert!(!out.status.success());
    assert_eq!(before, handles(&t.a));
    // This joiner needs no preparation. One would only hold its session.
    not_again(&t.b, CODEX, &[&y]);
    idle(&mut t.left, WAITING);

    again(&mut t);
    assert!(!t.b.home.join("codex-calls").exists());
    let (new_code, new_log) = round(&mut t, "second task", "second reply");
    assert_eq!(pids, [t.left.owner.child.id(), t.right.owner.child.id()]);
    assert!(t.x != x && t.y != y && t.token != token && new_code != code);
    assert!(!new_log.contains("first"));
    assert_eq!(log, t.a.ok(CLAUDE, &["log", "--pair", &x]));
    assert_eq!(log, t.b.ok(CODEX, &["log", "--pair", &y]));
    for (who, id) in &ignored {
        let status = t.a.ok(who, &["status", "--pair", id]);
        assert!(status.contains("prepared"), "{status}");
    }

    // The route is now waiting for the second pair's successor, not the first's.
    not_again(&t.a, CLAUDE, &[&x]);

    // Ctrl-C while idle ends the commands and leaves nothing behind.
    let before = (handles(&t.a), handles(&t.b));
    for screen in [&mut t.left, &mut t.right] {
        interrupt(screen);
        screen.exit(true);
    }
    assert_eq!(before, (handles(&t.a), handles(&t.b)));
    released(&t.a, CLAUDE);
    released(&t.b, CODEX);
    not_again(&t.a, CLAUDE, &[&t.x]);
    assert!(!t.b.home.join("codex-calls").exists());
}

#[test]
fn every_round_needs_both_approvals_and_a_refusal_stops_repeating() {
    for starter in [true, false] {
        let mut t = repeating(CODEX);
        round(&mut t, "first task", "first reply");
        again(&mut t);
        let before = handles(&t.b);
        t.right.answer(&t.token);
        t.right.until("Paste the verification");
        t.y = handles(&t.b).difference(&before).next().unwrap().clone();
        t.right.answer(&t.left.code());
        t.left.until(APPROVE);
        if starter {
            t.left.answer("n");
        } else {
            t.first_approval();
            t.right.answer("");
        }
        // Both commands exit, nothing was woken and both sessions are free.
        t.rejected();
    }
}

#[test]
fn an_interrupt_during_a_pair_ends_the_repeat_too() {
    let mut t = repeating(CODEX);
    t.verify();
    connect(&mut t);
    interrupt(&t.right);
    t.right.exit(true);
    t.left.exit(true);
    assert!(!t.left.read().contains(WAITING) && !t.right.read().contains(PASTE));
    // Only a clean finish can be followed by another round.
    not_again(&t.a, CLAUDE, &[&t.x]);
    released(&t.a, CLAUDE);
    released(&t.b, CODEX);
}

#[test]
fn a_paste_while_the_joiner_is_in_another_pair_claims_nothing() {
    let mut t = repeating(CODEX);
    round(&mut t, "first task", "first reply");
    let local = started(&t.b.ok(CODEX, &["start"]));
    t.b.ok(CLAUDE, &["join", &local]);
    again(&mut t);
    let before = handles(&t.b);
    t.right.answer(&t.token);
    t.right.exit(false);
    let out = t.right.read();
    assert!(out.contains(&format!("already in pair {local}")));
    assert!(!out.contains("Paste the verification"));
    assert_eq!(before, handles(&t.b));
    // The local pair goes on, and the invitation was not used up.
    t.b.ok(CLAUDE, &["say", "still here"]);
    assert!(t.b.read("codex-calls").contains("still here"));
    assert!(t.left.owner.child.try_wait().unwrap().is_none());
}

#[test]
fn changed_queue_configuration_cannot_redirect_a_repeat() {
    let mut t = repeating(CODEX);
    round(&mut t, "first task", "first reply");
    let config = t.b.home.join(".config/pair");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("agents.toml"),
        r#"
        [[agent]]
        id = "codex"
        name = "Codex"
        session_env = "CODEX_THREAD_ID"
        wake = "push"
        push = ["codex", "--different", "{session}", "{message}"]
    "#,
    )
    .unwrap();
    let before = handles(&t.b);
    t.right.answer(&t.token);
    t.right.exit(false);
    assert!(
        t.right
            .read()
            .contains("push program or agent home differs")
    );
    assert_eq!(before, handles(&t.b));
    assert!(!t.b.home.join("codex-calls").exists());
}

#[test]
fn a_route_saved_again_under_the_same_name_is_not_followed() {
    let other = World::new();
    let wrong = Server::new(&other, |_| {});
    let mut t = repeating(CODEX);
    round(&mut t, "first task", "first reply");
    let dir = wrong.dir.to_str().unwrap();
    for w in [&t.a, &t.b] {
        Screen::complete(w, &["remote", "forget", "desk"], true);
        Screen::complete(w, &["remote", "save", "desk", "--loopback", dir], true);
    }
    let before = handles(&t.b);
    let next = prepare_again(&t.a, CLAUDE, &t.x);
    t.right.answer(&t.token);
    for screen in [&mut t.left, &mut t.right] {
        screen.exit(false);
        let out = screen.read();
        assert!(out.contains("saved route changed") && !out.contains("pair1."));
    }
    assert_eq!(before, handles(&t.b));
    let status = t.a.ok(CLAUDE, &["status", "--pair", &next]);
    assert!(status.contains("repeat owner stopped"), "{status}");
    released(&t.a, CLAUDE);
    released(&t.b, CODEX);
}

#[test]
fn a_waiter_stopped_before_it_claims_releases_the_new_preparation() {
    for signal in [libc::SIGINT, libc::SIGKILL] {
        let mut t = repeating(CODEX);
        t.verify();
        connect(&mut t);
        t.a.ok(CLAUDE, &["end", "--pair", &t.x]);
        idle(&mut t.left, WAITING);
        // Freeze the owner command so that the request lands before the stop.
        faults::suspend(&t.left, &t.a, &t.x);
        let next = prepare_again(&t.a, CLAUDE, &t.x);
        let status = t.a.ok(CLAUDE, &["status", "--pair", &next]);
        assert!(status.contains("prepared"), "{status}");
        // A different owner command cannot claim a targeted request, by
        // selection or even with the exact fresh handle.
        for (args, why) in [
            (
                &["remote", "start", "--via", "desk"][..],
                "no prepared session",
            ),
            (
                &["remote", "start", &next, "--via", "desk"],
                "reserved for a waiting --repeat terminal",
            ),
        ] {
            let out = Screen::complete(&t.a, args, false);
            assert!(out.contains(why), "{out}");
        }
        not_again(&t.a, CLAUDE, &[&t.x]);
        // SAFETY: only our stopped and unreaped child can have this PID.
        assert_eq!(
            unsafe { libc::kill(t.left.owner.child.id() as libc::pid_t, signal) },
            0
        );
        faults::resume(&t.left);
        t.left.exit(signal == libc::SIGINT);
        assert!(!t.left.read().contains("pair1."));
        let status = t.a.ok(CLAUDE, &["status", "--pair", &next]);
        assert!(status.contains("repeat owner stopped"), "{status}");
        released(&t.a, CLAUDE);
    }
}

#[test]
fn a_joiner_that_listens_waits_for_a_fresh_preparation() {
    let mut t = repeating(GROK);
    t.verify();
    connect(&mut t);
    t.a.ok(CLAUDE, &["end", "--pair", &t.x]);
    idle(&mut t.left, WAITING);
    idle(&mut t.right, WAITING);
    // It could not be told about a handle that it did not prepare.
    assert!(!t.right.read().contains(PASTE));
    released(&t.b, GROK);

    let first = t.y.clone();
    t.x = prepare_again(&t.a, CLAUDE, &t.x);
    t.token = t.left.invitation();
    t.y = prepare_again(&t.b, GROK, &first);
    assert!(t.right.until(PASTE).contains(&t.y) && t.y != first);
    t.verify();
    connect(&mut t);
    t.b.ok(GROK, &["end", "--pair", &t.y]);
    idle(&mut t.left, WAITING);
    idle(&mut t.right, WAITING);
    for screen in [&mut t.left, &mut t.right] {
        interrupt(screen);
        screen.exit(true);
    }
}

#[test]
fn repeat_needs_one_saved_route_and_refuses_before_claiming() {
    let w = World::new();
    let server = Server::new(&w, |_| {});
    let dir = server.dir.to_str().unwrap();
    Screen::complete(&w, &["remote", "save", "desk", "--loopback", dir], true);
    let id = prepare(&w, CODEX);
    let socket = w.home.join("link");
    let socket = socket.to_str().unwrap();
    for verb in ["start", "join"] {
        for flags in [
            &["--repeat"][..],
            &["--via", "--repeat"],
            &["--repeat", "--via", "desk"],
            &["--via", "desk", "--repeat", "--repeat"],
            &["--via", "desk", "--repeat", "--approve"],
            &["--loopback", dir, "--repeat"],
            &["--socket", socket, "--repeat"],
            &["--socket", socket, "--approve", "--repeat"],
        ] {
            let args = [&["remote", verb, &id][..], flags].concat();
            Screen::complete(&w, &args, false);
            let status = w.ok(CODEX, &["status", "--pair", &id]);
            assert!(status.contains("prepared"), "{args:?}: {status}");
        }
        // Agents cannot leave one running, and output must be a terminal.
        let args = ["remote", verb, &id, "--via", "desk", "--repeat"];
        assert!(w.run(CODEX, &args).err.contains("owner terminal"));
        let (_master, slave) = terminal();
        let out = w.command(PLAIN, &args).stdin(slave).output().unwrap();
        assert!(!out.status.success());
        absent(&out.stdout, b"pair1.");
    }
    let status = w.ok(CODEX, &["status", "--pair", &id]);
    assert!(status.contains("prepared"), "{status}");
}
