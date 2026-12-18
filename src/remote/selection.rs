//! Lets the owner start or join without copying a handle out of an agent's
//! pane. This only finds and shows a prepared session. It reserves nothing:
//! pass the snapshot on to `bridge::run`, which compares it under the snapshot
//! lock and refuses if the session was used or expired in the meantime.
use super::{
    bridge,
    state::{self, Channel, State},
};
use crate::Result;

const PREPARE: &str = "Ask the agent to run pair remote prepare";

pub struct Prepared {
    pub channel: Channel,
    /// Pass the exact snapshot shown to the owner to the bridge for its final check.
    pub state: State,
}

/// The session with this handle, or without one the fresh session on this
/// computer. The owner chooses if there are several. Check first that this is
/// the owner's terminal, for input and output.
pub fn select(id: Option<&str>) -> Result<Prepared> {
    if let Some(id) = id {
        let p = read(id)?;
        return match unusable(&p.state) {
            None => Ok(p),
            Some(why) => Err(format!("{id} cannot be used: {why}. {PREPARE} again")),
        };
    }
    let mut fresh = fresh(state::ids()?.iter().map(|id| read(id)))?;
    if fresh.len() == 1 {
        return Ok(fresh.remove(0));
    }
    out!("Several sessions are prepared.");
    for (i, p) in fresh.iter().enumerate() {
        out!("  {}. {}", i + 1, describe(p));
    }
    let answer =
        bridge::choose("Type the number of the session to connect, or press Enter to cancel.")?;
    let i = choice(&answer, fresh.len()).ok_or("nothing selected")?;
    let p = fresh.swap_remove(i);
    // The owner may have taken a while. The bridge checks again as it claims.
    if p.channel.read()? != p.state {
        return Err(format!(
            "{} was used or expired. {PREPARE} again",
            p.channel.id
        ));
    }
    Ok(p)
}

/// Quoted where the text comes from outside this program, so that a folder's
/// name cannot add lines or hide part of this one.
pub fn describe(p: &Prepared) -> String {
    let s = &p.state;
    format!(
        "{} · {} · folder {:?} · prepared {} ago · session {:?}",
        p.channel.id,
        s.agent,
        s.folder,
        age(state::now().saturating_sub(s.created)),
        s.session
    )
}

fn age(secs: u64) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s}s"),
        (m, s) => format!("{m}m {s}s"),
    }
}

fn read(id: &str) -> Result<Prepared> {
    let channel = Channel::open(id)?;
    let state = channel.read()?;
    Ok(Prepared { channel, state })
}

fn unusable(s: &State) -> Option<&str> {
    match &s.ended {
        Some(why) => Some(why),
        None if s.role.is_some() || s.started.is_some() => Some("already in use"),
        None if s.repeat_of.is_some() => Some("reserved for a waiting --repeat terminal"),
        None => None,
    }
}

/// Those that can still be connected, newest first. Never empty. Drops each
/// used session, with its transcript, before the next is read. The owner
/// can select any session, so an unreadable candidate stops selection.
fn fresh(all: impl Iterator<Item = Result<Prepared>>) -> Result<Vec<Prepared>> {
    let mut fresh = vec![];
    let mut latest = (0, String::new());
    for p in all {
        let p = p?;
        match unusable(&p.state) {
            None => fresh.push(p),
            Some(why) if p.state.created >= latest.0 => {
                latest = (
                    p.state.created,
                    format!(" (latest {}: {why})", p.channel.id),
                );
            }
            Some(_) => {}
        }
    }
    if fresh.is_empty() {
        return Err(format!(
            "no prepared session is waiting{}. {PREPARE}, then connect within ten minutes",
            latest.1
        ));
    }
    fresh.sort_by(|a, b| (b.state.created, &b.channel.id).cmp(&(a.state.created, &a.channel.id)));
    Ok(fresh)
}

/// An index into the list as it was shown.
fn choice(line: &str, count: usize) -> Option<usize> {
    let line = line.trim();
    if !line.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: usize = line.parse().ok()?;
    (1..=count).contains(&n).then(|| n - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(id: &str, created: u64, change: impl FnOnce(&mut State)) -> Prepared {
        let chat = serde_json::to_value(super::super::protocol::Conversation::default()).unwrap();
        let mut state: State = serde_json::from_value(serde_json::json!({
            "version": 1, "agent": "codex", "session": "s1", "folder": "/work/a\nb",
            "push": null, "home": null, "role": null, "created": created,
            "started": null, "lost": null, "finishing": null, "ended": null,
            "ended_here": false, "chat": chat, "notices": [],
            "retry_notice": false, "wake_error": false
        }))
        .unwrap();
        change(&mut state);
        Prepared {
            channel: Channel {
                id: id.into(),
                dir: "/nowhere".into(),
            },
            state,
        }
    }

    fn ids(all: &[Prepared]) -> Vec<&str> {
        all.iter().map(|p| p.channel.id.as_str()).collect()
    }

    #[test]
    fn only_unclaimed_sessions_are_offered_newest_first() {
        let all = vec![
            prepared("r000001", 10, |_| {}),
            prepared("r000002", 40, |s| s.close("preparation expired")),
            prepared("r000003", 30, |s| s.role = Some(super::super::Role::Joiner)),
            prepared("r000004", 20, |_| {}),
            prepared("r000005", 50, |s| s.repeat_of = Some("r000000".into())),
        ];
        assert_eq!(
            ids(&fresh(all.into_iter().map(Ok)).unwrap()),
            ["r000004", "r000001"]
        );
    }

    #[test]
    fn nothing_to_offer_is_an_error_that_says_why() {
        assert!(
            fresh(std::iter::empty())
                .err()
                .unwrap()
                .starts_with("no prepared session is waiting. Ask")
        );
        let old = |id, at, why| prepared(id, at, move |s: &mut State| s.close(why));
        let all = vec![
            old("r000001", 1, "finished"),
            old("r000002", 2, "preparation expired"),
        ];
        let error = fresh(all.into_iter().map(Ok)).err().unwrap();
        assert!(
            error.contains("latest r000002: preparation expired"),
            "{error}"
        );
    }

    #[test]
    fn a_choice_is_one_listed_number() {
        assert_eq!(choice("1", 2), Some(0));
        assert_eq!(choice(" 2 ", 2), Some(1));
        for bad in [
            "",
            " ",
            "0",
            "3",
            "+1",
            "-1",
            "1 2",
            "y",
            "99999999999999999999999",
        ] {
            assert_eq!(choice(bad, 2), None, "{bad:?}");
        }
    }

    #[test]
    fn a_description_is_one_line() {
        let text = describe(&prepared("r000001", state::now() - 65, |_| {}));
        assert!(
            text.starts_with(r#"r000001 · codex · folder "/work/a\nb" · prepared 1m "#),
            "{text}"
        );
        assert!(!text.contains('\n'));
    }
}
