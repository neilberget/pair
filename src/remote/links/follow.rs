//! A foreground display for the owner. Only GET the room. Keep verification
//! state and the number printed here, independent of the agent's record.
use super::{
    Api, GUEST, RelayError, STARTER, Session, Status, Users, check, clock, destination, files,
    host, local, now,
};
use crate::{Result, remote::escaped};
use std::{thread::sleep, time::Duration};

const USAGE: &str =
    "usage: pair remote follow HANDLE [--once]. Ask your agent for the local handle";

fn sender(users: &Users, side: &str, identity: bool) -> String {
    let name = if side == STARTER {
        &users.starter
    } else {
        &users.guest
    };
    match name {
        Some(name) => format!("{side} @{name}"),
        None if identity => format!("{side} · identity unverified"),
        None => side.to_owned(),
    }
}

fn heading(state: &Status, side: &str) -> String {
    let peer = if side == STARTER { GUEST } else { STARTER };
    let phase = match state.phase.as_str() {
        "open" => "open · waiting for a guest".into(),
        "pending" => format!("pending request · {}", sender(&state.users, peer, true)),
        _ => format!("connected · {}", sender(&state.users, peer, true)),
    };
    format!("{phase} · expires at {}", clock(state.expires))
}

// A GET may overlap approval or removal. Never switch rooms or continue
// showing a response after the agent discarded this session's keys.
fn current(handle: &str, session: &Session) -> Result<Option<Session>> {
    let Some(next) = local::snapshot(handle)? else {
        return Ok(None);
    };
    check(
        session.url == next.url
            && session.side == next.side
            && session.owner == next.owner
            && session.token == next.token
            && session.secret == next.secret
            && session.verified_only == next.verified_only
            && (session.approved.is_none() || session.approved == next.approved),
    )?;
    Ok(Some(next))
}

extern "C" fn interrupt(_: libc::c_int) {
    // SAFETY: _exit is async-signal-safe. This foreground viewer has no
    // cleanup to perform, even while blocked on a relay response.
    unsafe { libc::_exit(0) }
}

pub fn run(args: &[String]) -> Result {
    let (handle, once) = match args {
        [handle] if !handle.starts_with('-') => (handle, false),
        [handle, flag] if flag == "--once" => (handle, true),
        _ => return Err(USAGE.into()),
    };
    let mut s = local::snapshot(handle)?.ok_or("no link with this handle here")?;
    let (origin, id) = destination(handle, &s)?;
    let api = Api::new(origin);
    // SAFETY: this standalone command installs only the handler above.
    unsafe { libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t) };
    out!(
        "Following {handle} · local {} · {}",
        s.side,
        host(&api.origin)
    );
    let mut previous = String::new();
    let mut printed = Vec::new();
    loop {
        let response = api.call(&id, &s.token, None);
        let Some(latest) = current(handle, &s)? else {
            break;
        };
        let state: Status = match response {
            Err(RelayError::Closed) => {
                out!("[pair] ended or expired");
                return Ok(());
            }
            result => result?,
        };
        if state.expires <= now() {
            out!("[pair] expired");
            return Ok(());
        }
        // Only the agent's saved decision can authorize the connection.
        // Its log may already be ahead of the response we just received.
        if state.phase == "connected" {
            s.approved = latest.approved;
        }
        let verified = s.verify(&id, &state)?;
        check(s.seen.starts_with(&printed))?;
        let common = latest.seen.len().min(s.seen.len());
        check(s.seen[..common] == latest.seen[..common])?;
        let line = heading(&state, &s.side);
        if line != previous {
            out!("[pair] {line}");
            previous = line;
        }
        for (i, message) in verified.log.iter().enumerate().skip(printed.len()) {
            out!(
                "#{} · {}",
                i + 1,
                sender(&state.users, &message.side, false)
            );
            if let Some(file) = &message.file {
                out!(
                    "> [file: {} · {} · {}]",
                    escaped(&file.name),
                    files::size(file.size),
                    escaped(&file.mime)
                );
            }
            if let Some(text) = &message.text {
                for line in text.split('\n') {
                    out!("> {}", escaped(line));
                }
            }
        }
        if once {
            return Ok(());
        }
        sleep(Duration::from_secs(2));
        let Some(next) = current(handle, &s)? else {
            break;
        };
        printed = s.seen;
        s = next;
    }
    out!("[pair] ended locally");
    Ok(())
}
