//! Only a live owner terminal remembers which local session to wait for.
//! Each new round gets its own room, keys, log, approvals and message limit.
use super::{Ordering, Ready, Role, Route, STOP, Transport, loopback, state, terminal};
use crate::{
    Result,
    remote::{self, route::SavedRoute, selection::Prepared},
};
use std::{
    io::{self, IsTerminal},
    thread::sleep,
    time::{Duration, Instant},
};

pub(in crate::remote) fn run(mut p: Prepared, role: Role, name: &str, route: Route) -> Result {
    let original = route.pin();
    out!("Repeat enabled for this local session. Keep it open in the same folder. Ctrl-C stops.");
    super::run(&p.channel, role, Transport::Encrypted(route), &p.state)?;
    while !STOP.load(Ordering::Relaxed) && p.channel.read()?.ended.as_deref() == Some("finished") {
        let idle = Idle::new();
        out!(
            "Repeat via {name} · {:?} in {:?} · ten minutes · Ctrl-C stops.",
            p.state.session,
            p.state.folder
        );
        let next = if role == Role::Joiner && p.state.can_rejoin() {
            rejoin(&p, name, &original, &idle)
        } else {
            requested(&p, role, name, &original, &idle)
        };
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        p = next?;
    }
    Ok(())
}

// The agent must explicitly target this waiter. A plain prepare, even
// from this very session, is never an invitation to start a new round.
fn requested(
    previous: &Prepared,
    role: Role,
    name: &str,
    original: &SavedRoute,
    idle: &Idle,
) -> Result<Prepared> {
    let prior = &previous.channel;
    let _waiting = prior
        .exclusive("repeat")?
        .ok_or("another owner is waiting")?;
    let request = match role {
        Role::Starter => "Pair again using the waiting terminals. Give the other agent this task…",
        Role::Joiner => "Join again using the waiting terminals.",
    };
    out!("Waiting for this session. Tell your agent “{request}”");
    out!("The agent runs pair remote prepare --again {}", prior.id);
    let (channel, state) = loop {
        idle.check().map_err(|e| e.to_string())?;
        if let Some(next) = prior.successor()? {
            break next;
        }
        sleep(Duration::from_millis(200));
    };
    if !state.same_target(&previous.state) {
        return Err("repeat session or folder changed".into());
    }
    let p = Prepared { channel, state };
    remote::show(role, &p);
    let route = Route::reopen(name, original)?;
    idle.check().map_err(|e| e.to_string())?;
    super::run(&p.channel, role, Transport::Encrypted(route), &p.state)?;
    Ok(p)
}

// A session-addressed queue can receive the new handle in the first
// message. Wait without reserving that session or contacting the relay.
fn rejoin(previous: &Prepared, name: &str, original: &SavedRoute, idle: &Idle) -> Result<Prepared> {
    out!("Check that this session is still open. No new join request needed.");
    let invitation =
        terminal::read_line(None, "Paste the invitation (hidden)", true, || idle.check())
            .and_then(|line| loopback::parse_invite(&line))
            .map_err(|e| e.to_string())?;
    let route = Route::reopen(name, original)?;
    let instance = pair_wire::random().map_err(|e| e.to_string())?;
    idle.check().map_err(|e| e.to_string())?;
    let (channel, state, _lifetime) = state::repeat_join(&previous.state, idle.until)?;
    let p = Prepared { channel, state };
    remote::show(Role::Joiner, &p);
    super::serve(
        &p.channel,
        Role::Joiner,
        Ready::Encrypted(route, None, Some(invitation)),
        &p.state.session,
        p.state.push.clone(),
        instance,
    )?;
    Ok(p)
}

// Wall time also counts a laptop sleeping with the terminal open.
struct Idle {
    since: Instant,
    until: u64,
}

impl Idle {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            until: state::now() + state::PREPARE,
        }
    }

    fn check(&self) -> io::Result<()> {
        if STOP.load(Ordering::Relaxed) || !io::stdin().is_terminal() || !io::stdout().is_terminal()
        {
            return Err(io::Error::other("repeat stopped"));
        }
        if state::now() >= self.until || self.since.elapsed().as_secs() >= state::PREPARE {
            return Err(io::Error::other("repeat wait expired. Prepare a new pair"));
        }
        Ok(())
    }
}
