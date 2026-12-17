//! Start without a handle. Several agents share one home here, as on the
//! owner's computer, and each prepares its own session.
use super::*;

const CHOOSE: &str = "Type the number";

struct Desk {
    server: Server,
    w: World,
}

impl Desk {
    fn new() -> Self {
        let w = World::new();
        Self {
            server: Server::new(&w, |_| {}),
            w,
        }
    }

    fn start(&self) -> Screen {
        let dir = self.server.dir.to_str().unwrap();
        Screen::command(&self.w, &["remote", "start", "--loopback", dir])
    }

    fn refused(&self, mut screen: Screen, why: &str) {
        screen.exit(false);
        let out = screen.read();
        assert!(!out.contains("pair1."));
        assert!(out.contains(why), "expected {why}");
    }

    /// Reading the status also notices that a preparation ran out.
    fn phase(&self, who: &[(&str, &str)], id: &str) -> String {
        let out = self.w.ok(who, &["status", "--pair", id]);
        out.split(" · ").nth(1).unwrap().into()
    }

    fn expire(&self, id: &str) {
        let file = self.w.state().join("remote").join(id).join("state.json");
        let mut state: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        state["created"] = 0.into();
        fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    }
}

/// The number shown for a session. Those prepared in the same second have no
/// fixed order.
fn number(list: &str, id: &str) -> String {
    let line = list.lines().find(|l| l.contains(id)).unwrap();
    line.trim().split('.').next().unwrap().into()
}

#[test]
fn one_waiting_session_needs_no_handle_and_none_is_refused() {
    let d = Desk::new();
    d.refused(d.start(), "no prepared session is waiting. Ask");

    let old = prepare(&d.w, CODEX);
    d.expire(&old);
    d.refused(d.start(), &format!("latest {old}: preparation expired"));

    // The expired one is not offered, so there is nothing to choose.
    let id = prepare(&d.w, CLAUDE);
    let mut screen = d.start();
    screen.invitation();
    let out = screen.read();
    assert!(out.contains(&id) && out.contains("claude-1"), "{id}");
    assert!(!out.contains(CHOOSE) && !out.contains(&old));
    assert_eq!(d.phase(CLAUDE, &id), "connecting");

    // Now in use by the first terminal.
    d.refused(d.start(), &format!("latest {id}: already in use"));
}

#[test]
fn several_waiting_sessions_need_a_choice() {
    let d = Desk::new();
    let (x, y) = (prepare(&d.w, CLAUDE), prepare(&d.w, CODEX));
    let mut screen = d.start();
    let list = screen.until(CHOOSE);
    for (id, agent, session) in [(&x, "claude", "claude-1"), (&y, "codex", "thread-1")] {
        let line = list.lines().find(|l| l.contains(id.as_str())).unwrap();
        for part in [agent, session, "folder", "prepared", " ago"] {
            assert!(line.contains(part), "{line}");
        }
    }
    screen.answer(&number(&list, &y));
    screen.invitation();
    assert_eq!(d.phase(CODEX, &y), "connecting");
    assert_eq!(d.phase(CLAUDE, &x), "prepared");
}

#[test]
fn anything_but_a_listed_number_cancels_and_claims_nothing() {
    let d = Desk::new();
    let (x, y) = (prepare(&d.w, CLAUDE), prepare(&d.w, CODEX));
    for answer in ["", "0", "3", "y", x.as_str()] {
        let mut screen = d.start();
        screen.until(CHOOSE);
        screen.answer(answer);
        d.refused(screen, "nothing selected");
    }
    assert_eq!(d.phase(CLAUDE, &x), "prepared");
    assert_eq!(d.phase(CODEX, &y), "prepared");
}

#[test]
fn a_session_taken_or_expired_during_the_choice_is_refused() {
    for expire in [false, true] {
        let d = Desk::new();
        let (x, y) = (prepare(&d.w, CLAUDE), prepare(&d.w, CODEX));
        let mut screen = d.start();
        let list = screen.until(CHOOSE);
        let mut other = None;
        if expire {
            d.expire(&x);
        } else {
            let mut winner = Screen::open(&d.w, "start", &x, &d.server.dir);
            winner.invitation();
            other = Some(winner);
        }
        screen.answer(&number(&list, &x));
        d.refused(screen, &format!("{x} was used or expired"));
        // The loser neither stopped the winner nor fell back to the other one.
        let phase = if expire { "ended" } else { "connecting" };
        assert_eq!(d.phase(CLAUDE, &x), phase);
        assert_eq!(d.phase(CODEX, &y), "prepared");
        drop(other);
    }
}

#[test]
fn plaintext_repeats_must_name_the_session_the_owner_inspected() {
    let d = Desk::new();
    let id = prepare(&d.w, CODEX);
    let path = d.w.home.join("socket");
    for verb in ["start", "join"] {
        let args = [
            "remote",
            verb,
            "--socket",
            path.to_str().unwrap(),
            "--approve",
        ];
        for args in [&args[..4], &args[..]] {
            assert!(Screen::complete(&d.w, args, false).contains("explicit local handle"));
        }
    }
    assert!(!path.exists());
    assert_eq!(d.phase(CODEX, &id), "prepared");
}
