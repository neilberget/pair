//! Fixed local notices only. A watcher can neither accept a guest nor pass
//! arbitrary peer text to an idle session.
use crate::{Result, agents::Wake};
use serde::{Deserialize, Serialize};
use std::{
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// What a watcher may say. Each is fixed text with no word from the peer.
/// A message notice carries how many messages there are, so that one which
/// arrives late can be told from news.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Request,
    Message(usize),
    Closed,
    Unused,
}

/// How this agent hears of a request, of messages and of the end. `watched`
/// says that its watch from an earlier step is still running.
pub(super) fn instructions(handle: &str, starting: bool, watched: bool) -> Result {
    let me = super::super::identity()?.ok_or("missing agent session")?;
    let partner = if starting { "a link request" } else { "a link session" };
    match me.agent.wake {
        Wake::Push => {
            // A second watcher ends at once, so this only fills a gap.
            spawn(&me.agent, handle)?;
            if starting {
                out!(
                    "Watching for one request, then for messages. If no notice arrives, check pair remote status {handle}"
                );
            } else {
                out!(
                    "Watching for messages. If no notice arrives, check pair remote receive {handle}"
                );
            }
        }
        Wake::Lines if watched => out!(
            "Your watch is still running and now tells you of messages. Read them with pair remote receive {handle}"
        ),
        Wake::Lines => {
            let command = format!("pair remote watch {handle}");
            out!("{}", me.agent.listen(&command, partner, &me.session));
            out!(
                "This one watch lasts the whole session. It prints one fixed line for a join request, for new messages and for the end, never the message. Leave it running: a second one for this handle ends at once. Read messages with pair remote receive {handle}"
            );
        }
        Wake::Exit => {
            let command = format!("pair remote watch {handle} --once");
            out!("{}", me.agent.listen(&command, partner, &me.session));
            out!(
                "This watch ends with one fixed line for a join request, for new messages or for the end, never the message. Read messages with pair remote receive {handle}, then start the watch again."
            );
        }
    }
    Ok(())
}

/// After a queued agent has read or accepted something. Says nothing: the
/// caller has just printed what matters.
pub(super) fn again(handle: &str) {
    if let Ok(Some(me)) = super::super::identity()
        && me.agent.wake == Wake::Push
    {
        let _ = spawn(&me.agent, handle);
    }
}

fn spawn(agent: &crate::agents::Agent, handle: &str) -> Result {
    // The process has no interactive input and inherits this exact session.
    // It rereads local credentials itself. No URL or token goes in argv.
    super::super::state::push_config(agent)?;
    let binary = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(binary)
        .args(["remote", "watch", handle])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| "could not start the watcher")?;
    Ok(())
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(super) enum Outcome {
    Printed,
    Queued,
    Unconfirmed,
    Retrying,
    Failed,
}

impl Outcome {
    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Printed => "Notice printed for the monitor",
            Self::Queued => "Notice queued. Reading is unconfirmed",
            Self::Unconfirmed => "Notice delivery unconfirmed. Do not requeue",
            Self::Retrying => "Notice retrying after a failed launch",
            Self::Failed => "Notice not started. Use the request below",
        }
    }
}

// Err means no process started. Once spawned, even a nonzero exit may
// follow successful delivery. Never allow that case to trigger a retry.
pub(super) fn deliver(handle: &str, kind: Kind) -> Result<Outcome> {
    let text = match kind {
        Kind::Request => format!("Pair link · join request · check pair remote status {handle}"),
        Kind::Message(count) => format!(
            "Pair link · new message · {count} so far · read pair remote receive {handle}"
        ),
        Kind::Closed => format!("Pair link · session closed · run pair remote end {handle}"),
        Kind::Unused => format!(
            "Pair link · link ended unused · for a fresh one run pair remote share --again {handle}"
        ),
    };
    let me = super::super::identity()?.ok_or("missing agent session")?;
    let (push, _) = super::super::state::push_config(&me.agent)?;
    let Some(command) = push else {
        out!("{text}");
        return Ok(Outcome::Printed);
    };
    let (program, args) = command.split_first().ok_or("missing queue command")?;
    if !args.iter().any(|s| s.contains("{session}"))
        || !args.iter().any(|s| s.contains("{message}"))
    {
        return Err("a link notice needs a session-specific queue".into());
    }
    let mut child = Command::new(program)
        .args(
            args.iter()
                .map(|a| crate::agents::fill(a, &[("session", &me.session), ("message", &text)])),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "could not start the local queue")?;
    let limit = Instant::now() + Duration::from_secs(5);
    while Instant::now() < limit {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(Outcome::Queued),
            Ok(None) => sleep(Duration::from_millis(50)),
            _ => break,
        }
    }
    let _ = child.kill();
    // The queue may have succeeded between try_wait and kill.
    if child.wait().is_ok_and(|status| status.success()) {
        return Ok(Outcome::Queued);
    }
    Ok(Outcome::Unconfirmed)
}
