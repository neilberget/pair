//! Foreground owner bridge. The Unix socket is a same-user test fixture,
//! NOT an authenticated transport. Only the two live processes can resume.
mod loopback;
mod noise;
pub(super) mod repeat;
mod terminal;

use super::{
    preview,
    protocol::{Handoff, Report, Role, Update},
    route::Route,
    state::{self, Channel, State, now},
};
use crate::{Result, agents, store::at};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};
pub(super) use terminal::choose;

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn interrupt(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

const TICK: Duration = Duration::from_millis(60);
const MAX_FRAME: usize = 64 * 1024;
// Reject a mixed build before activation. This versions conversation
// records only, independently of the local snapshot and invitation formats.
const FRAME_VERSION: u8 = 2;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Frame {
    Hello {
        version: u8,
        role: Role,
        instance: [u8; 16],
    },
    RequestReport,
    Report(Report),
    Update(Update),
    Stop,
}

fn send(stream: &mut impl Write, frame: &Frame) -> io::Result<()> {
    let bytes = serde_json::to_vec(frame)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::from(ErrorKind::InvalidData));
    }
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)?;
    stream.flush()
}

fn receive(stream: &mut impl Read) -> io::Result<Frame> {
    let mut size = [0; 4];
    stream.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::from(ErrorKind::InvalidData));
    }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| io::Error::from(ErrorKind::InvalidData))
}

trait Frames {
    // The Unix fixture has a blocking, length-prefixed reader. Only complete
    // WebSocket messages support polling for local changes between rounds.
    const HEARTBEAT: Option<Duration> = None;
    fn send(&mut self, frame: &Frame) -> io::Result<()>;
    fn receive(&mut self) -> io::Result<Option<Frame>>;
}

impl Frames for UnixStream {
    fn send(&mut self, frame: &Frame) -> io::Result<()> {
        send(self, frame)
    }
    fn receive(&mut self) -> io::Result<Option<Frame>> {
        receive(self).map(Some)
    }
}

fn recoverable(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::BrokenPipe
            | ErrorKind::TimedOut
            | ErrorKind::WouldBlock
            | ErrorKind::ConnectionAborted
    )
}

pub(super) enum Transport<'a> {
    Socket(&'a str),
    Encrypted(Route),
}

// Complete local setup before consuming the exact preparation the owner saw.
enum Ready {
    Socket(Socket),
    Encrypted(
        Route,
        Option<zeroize::Zeroizing<pair_wire::Key>>,
        Option<loopback::Invitation>,
    ),
}

struct Socket {
    path: PathBuf,
    bound: Option<(UnixListener, u64)>,
}

impl Socket {
    fn open(path: &Path, role: Role) -> Result<Self> {
        let parent = path
            .parent()
            .filter(|_| path.is_absolute() && path.file_name().is_some())
            .ok_or("socket needs an absolute path")?;
        let dir = at(parent, fs::canonicalize(parent))?;
        let meta = at(&dir, dir.metadata())?;
        // SAFETY: geteuid has no preconditions.
        if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err("use a private socket directory you own (mode 700)".into());
        }
        let path = dir.join(path.file_name().unwrap());
        let bound = if role == Role::Starter {
            let listener = at(&path, UnixListener::bind(&path))?;
            at(&path, listener.set_nonblocking(true))?;
            Some((listener, at(&path, path.symlink_metadata())?.ino()))
        } else {
            None
        };
        Ok(Self { path, bound })
    }

    fn connect(&self) -> io::Result<UnixStream> {
        let stream = match &self.bound {
            Some((listener, _)) => listener.accept()?.0,
            None => {
                let meta = self.path.symlink_metadata()?;
                // SAFETY: geteuid has no preconditions.
                if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
                    return Err(io::Error::from(ErrorKind::PermissionDenied));
                }
                UnixStream::connect(&self.path)?
            }
        };
        // On macOS an accepted socket inherits the nonblocking listener flag.
        stream.set_nonblocking(false)?;
        let timeout = Some(Duration::from_secs(3));
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;
        Ok(stream)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if let Some((_, inode)) = &self.bound
            && self
                .path
                .symlink_metadata()
                .is_ok_and(|m| m.ino() == *inode && m.file_type().is_socket())
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

// What can change locally while the peer is quiet. Include the receipt
// for each entry so a new commit, listener drain or push prompts a round.
#[derive(PartialEq)]
struct Progress {
    receipts: Vec<Handoff>,
    pending: Option<u32>,
    extended: bool,
    finishing: bool,
}

impl Progress {
    fn at(s: &State) -> Self {
        Self {
            receipts: s.chat.log.iter().map(|e| e.handoff).collect(),
            pending: s.chat.pending.as_ref().map(|r| r.id),
            extended: s.chat.extended,
            finishing: s.chat.finishing,
        }
    }
}

struct Bridge<'a> {
    ch: &'a Channel,
    role: Role,
    instance: [u8; 16],
    peer: Option<[u8; 16]>,
    push: Option<Vec<String>>,
    session: String,
    rejoined: bool,
    start: Option<Instant>,
    agreed_start: Option<u64>,
    finish_warnings: Vec<String>,
}

pub(super) fn run(ch: &Channel, role: Role, transport: Transport<'_>, prepared: &State) -> Result {
    let _lifetime = ch.exclusive("bridge")?.ok_or("bridge already running")?;
    let agent = agents::named(&prepared.agent)?;
    let (push, home) = state::push_config(&agent)?;
    if push != prepared.push || home != prepared.home {
        return Err("push program or agent home differs from the prepared session".into());
    }
    let instance = pair_wire::random().map_err(|e| e.to_string())?;
    let transport = match transport {
        Transport::Socket(path) => Ready::Socket(Socket::open(Path::new(path), role)?),
        Transport::Encrypted(route) => {
            let key = (role == Role::Starter)
                .then(|| route.credential())
                .transpose()?;
            Ready::Encrypted(route, key, None)
        }
    };
    // SAFETY: only this single-threaded foreground process installs the
    // handler. The handler performs just an atomic store.
    unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(sig, interrupt as *const () as libc::sighandler_t);
        }
    }
    ch.update(|s| {
        if s != prepared {
            return Err("preparation changed or expired".into());
        }
        s.role = Some(role);
        Ok(())
    })?;
    serve(ch, role, transport, &prepared.session, push, instance)
}

// The caller holds the bridge lock and has just validated the local push
// configuration. Both paths get a completely new bridge for each claim.
fn serve(
    ch: &Channel,
    role: Role,
    transport: Ready,
    session: &str,
    push: Option<Vec<String>>,
    instance: [u8; 16],
) -> Result {
    let mut bridge = Bridge {
        ch,
        role,
        instance,
        peer: None,
        push,
        session: session.to_owned(),
        rejoined: matches!(transport, Ready::Encrypted(_, _, Some(_))),
        start: None,
        agreed_start: None,
        finish_warnings: Vec::new(),
    };
    out!("Waiting for the other owner.");
    let result = match transport {
        Ready::Socket(socket) => bridge.serve(socket),
        Ready::Encrypted(route, key, invitation) => {
            loopback::run(&mut bridge, route, key, invitation)
                .map_err(|e| format!("encrypted bridge stopped: {e}"))
        }
    };
    ch.update(|s| {
        s.close("bridge stopped");
        Ok(())
    })?;
    let s = ch.read()?;
    if s.ended.as_deref() == Some("finished")
        && (!s.ended_here || !bridge.finish_warnings.is_empty())
        && bridge.push.is_some()
        && !STOP.load(Ordering::Relaxed)
    {
        let mut notice = format!("[pair] {} ended · finished", ch.id);
        for warning in &bridge.finish_warnings {
            notice.push(' ');
            notice.push_str(warning);
        }
        bridge.push(&notice, true);
    }
    super::summary(&s);
    result
}

impl Bridge<'_> {
    fn stopped(&self) -> Result<bool> {
        Ok(self.current()?.ended.is_some())
    }

    fn current(&self) -> Result<State> {
        let reason = if STOP.load(Ordering::Relaxed) {
            Some("owner stopped")
        } else if self
            .start
            .is_some_and(|t| t.elapsed().as_secs() >= state::ACTIVE)
        {
            Some("expired")
        } else {
            None
        };
        if let Some(reason) = reason {
            self.ch.update(|s| {
                s.close(reason);
                Ok(())
            })?;
        }
        self.ch.read()
    }

    fn serve(&mut self, socket: Socket) -> Result {
        while !self.stopped()? {
            let mut stream = match socket.connect() {
                Ok(stream) => stream,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::NotFound | ErrorKind::ConnectionRefused
                    ) =>
                {
                    sleep(TICK);
                    continue;
                }
                Err(e) => return Err(format!("socket: {e}")),
            };
            match self.exchange(&mut stream) {
                Ok(()) => return Ok(()),
                Err(e) if recoverable(&e) => {
                    self.disconnected()?;
                    sleep(TICK);
                }
                Err(e) => return Err(format!("bridge stopped: {e}")),
            }
        }
        Ok(())
    }

    fn disconnected(&self) -> Result {
        self.ch.update(|s| {
            if s.started.is_some() && s.ended.is_none() && s.lost.is_none() {
                s.lost = Some(now());
                out!("Disconnected. Sends paused.");
            }
            Ok(())
        })
    }

    fn exchange(&mut self, stream: &mut UnixStream) -> io::Result<()> {
        let invalid = || io::Error::from(ErrorKind::InvalidData);
        send(
            stream,
            &Frame::Hello {
                version: FRAME_VERSION,
                role: self.role,
                instance: self.instance,
            },
        )?;
        let Frame::Hello {
            version: FRAME_VERSION,
            role,
            instance,
        } = receive(stream)?
        else {
            return Err(invalid());
        };
        if role == self.role || self.peer.is_some_and(|id| id != instance) {
            return Err(invalid());
        }
        self.peer = Some(instance);
        self.converse(stream)
    }

    // Only a local socket with a recognized greeting or a mutually approved
    // Noise channel can reach this point.
    fn converse(&mut self, stream: &mut impl Frames) -> io::Result<()> {
        let result = self.rounds(stream);
        // Interrupts also wake a blocked encrypted read. Only Stop may go
        // out after a local cancellation, and only over the current channel.
        if self.stopped().map_err(io::Error::other)? {
            let state = self.ch.read().map_err(io::Error::other)?;
            if !matches!(state.ended.as_deref(), Some("peer stopped" | "finished")) {
                let _ = stream.send(&Frame::Stop);
            }
            return Ok(());
        }
        result
    }

    fn rounds<F: Frames>(&mut self, stream: &mut F) -> io::Result<()> {
        let mut last = None;
        let mut waiting = false;
        let mut peer = Instant::now();
        loop {
            let s = self.current().map_err(io::Error::other)?;
            if s.ended.is_some() {
                return Ok(());
            }
            if F::HEARTBEAT.is_some_and(|interval| peer.elapsed() >= interval * 2) {
                return Err(ErrorKind::TimedOut.into());
            }
            // Only one report can be outstanding. A starter with new work
            // may request one, including while a report is already in flight.
            if !waiting {
                let progress = Progress::at(&s);
                let changed = last.as_ref() != Some(&progress)
                    || s.retry_notice
                    || (self.push.is_some() && !s.chat.finishing && !s.notices.is_empty());
                let due = F::HEARTBEAT.is_none_or(|interval| peer.elapsed() >= interval);
                if self.role == Role::Joiner && (changed || due || s.chat.finishing) {
                    stream.send(&Frame::Report(s.chat.report()))?;
                    last = Some(progress);
                    waiting = true;
                } else if self.role == Role::Starter
                    && F::HEARTBEAT.is_some()
                    && last.is_some()
                    && changed
                {
                    stream.send(&Frame::RequestReport)?;
                    waiting = true;
                }
            }
            let Some(frame) = stream.receive()? else {
                continue;
            };
            if matches!(frame, Frame::RequestReport)
                && self.role == Role::Joiner
                && F::HEARTBEAT.is_some()
            {
                if !waiting {
                    last = None;
                }
                continue;
            }
            if matches!(frame, Frame::Stop) {
                self.ch
                    .update(|s| {
                        s.close("peer stopped");
                        Ok(())
                    })
                    .map_err(io::Error::other)?;
                return Ok(());
            }
            if self.role == Role::Joiner && !waiting {
                return Err(ErrorKind::InvalidData.into());
            }
            waiting = false;
            peer = Instant::now();
            let (reply, close) = self
                .ch
                .update(|s| {
                    let result = self.round(s, frame)?;
                    if self.role == Role::Starter {
                        last = Some(Progress::at(s));
                    }
                    Ok(result)
                })
                .map_err(io::Error::other)?;
            if self.stopped().map_err(io::Error::other)? {
                return Ok(());
            }
            if let Some(reply) = reply {
                stream.send(&Frame::Update(reply))?;
            }
            if self.start.is_none() {
                self.start = Some(Instant::now());
                out!("Connected.");
            } else if s.lost.is_some() {
                out!("Reconnected.");
            }
            self.dispatch().map_err(io::Error::other)?;
            if close {
                self.ch
                    .update(|s| {
                        s.close("finished");
                        Ok(())
                    })
                    .map_err(io::Error::other)?;
                return Ok(());
            }
            if self.role == Role::Joiner {
                sleep(TICK);
            }
        }
    }

    fn round(&mut self, s: &mut State, frame: Frame) -> Result<(Option<Update>, bool)> {
        if s.ended.is_some() {
            return Ok((None, true));
        }
        let extended = s.chat.extension_confirmed;
        let rejected = s.chat.rejected;
        let previous: Vec<_> = s.chat.log.iter().map(|e| e.handoff).collect();
        let at_limit = s.chat.peer_stored == s.chat.limit();
        let result = match (self.role, frame) {
            (Role::Starter, Frame::Report(r)) => {
                let update = s.chat.decide(r)?;
                let close = update.closed();
                (Some(update), close)
            }
            (Role::Joiner, Frame::Update(u)) => {
                let close = u.closed();
                s.chat.apply(u)?;
                (None, close)
            }
            _ => return Err("unexpected peer record".into()),
        };
        if s.started.is_none() {
            s.started = Some(self.agreed_start.unwrap_or_else(now));
            if self.role == Role::Starter {
                s.notice(format!(
                    "Connected. Send the first task with pair say --pair {} 'TEXT'.",
                    self.ch.id
                ));
            }
        }
        s.lost = None;
        if s.chat.finishing {
            s.finish();
        }
        if rejected != s.chat.rejected
            && let Some(id) = s.chat.rejected
        {
            s.notice(format!("Request {id} rejected at the message limit."));
        }
        for (i, old) in previous.into_iter().enumerate() {
            let e = &s.chat.log[i];
            if old == e.handoff || e.message.author != self.role {
                continue;
            }
            let id = e.message.request.id;
            let warning = match e.handoff {
                Handoff::Failed => format!("Request {id} stored but peer wake failed."),
                Handoff::Dispatching => {
                    format!("Request {id} stored but peer wake unconfirmed. Do not resubmit.")
                }
                _ => continue,
            };
            // A stalled warning queue must not hold up the final receipts.
            // The log already contains the handoff. Include late warnings
            // in the single end notice after both sides finish.
            if self.push.is_some() && s.chat.finishing {
                self.finish_warnings.push(warning);
            } else {
                s.notice(warning);
            }
        }
        if !at_limit && s.chat.peer_stored == s.chat.limit() && !s.chat.finishing {
            if self.role == Role::Starter && !s.chat.extended {
                out!(
                    "40 messages stored. To continue, run pair more --pair {} in another owner terminal.",
                    self.ch.id
                );
            } else {
                out!("Message limit reached ({}).", s.chat.limit());
            }
        }
        if !extended && s.chat.extension_confirmed {
            s.notice("Owner approved 80 messages total.".into());
        }
        if s.retry_notice && !s.chat.finishing && !s.chat.busy(self.role) {
            s.retry_notice = false;
            if s.chat.log.len() < s.chat.limit() {
                s.notice("Ready to send again.".into());
            } else {
                s.notice("Message limit reached. Ask the owner.".into());
            }
        }
        Ok(result)
    }

    // Persist intent before the external side effect. A lost receipt is
    // uncertain forever, never a reason to deliver the same push again.
    fn dispatch(&self) -> Result {
        if self.push.is_none() {
            return Ok(());
        }
        // At most one incoming message per round. Return to the peer
        // between queue calls so slow notices cannot stack up timeouts.
        let work = self.ch.update(|s| {
            if s.ended.is_some() || STOP.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if let Some(i) = s.next_incoming() {
                let e = &mut s.chat.log[i];
                e.handoff = Handoff::Dispatching;
                return Ok(Some((Some(i), preview(self.ch, i, e, self.rejoined))));
            }
            if !s.chat.finishing && !s.notices.is_empty() {
                return Ok(Some((None, format!("[pair] {}", s.notices.remove(0)))));
            }
            Ok(None)
        })?;
        let Some((index, text)) = work else {
            return Ok(());
        };
        if self.stopped()? {
            return Ok(());
        }
        let result = self.push(&text, false);
        self.ch.update(|s| {
            if let Some(i) = index {
                s.chat.log[i].handoff = result;
            }
            s.wake_error |= result != Handoff::Queued;
            Ok(())
        })
    }

    // Keep the Unix fixture below its three-second socket timeout. On the
    // encrypted link allow a cold queue process more time, still well below
    // a heartbeat. An end notice runs only after a normal close.
    fn push(&self, text: &str, end_notice: bool) -> Handoff {
        let Some((program, args)) = self.push.as_ref().and_then(|v| v.split_first()) else {
            return Handoff::Failed;
        };
        let args = args
            .iter()
            .map(|a| agents::fill(a, &[("message", text), ("session", &self.session)]));
        let mut child = match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                out!(
                    "Could not start local queue: {e}. Check pair log --pair {}",
                    self.ch.id
                );
                return Handoff::Failed;
            }
        };
        let mut timeout = Duration::from_secs(if self.agreed_start.is_some() { 5 } else { 2 });
        let start = Instant::now();
        let mut checked = start;
        let reason = loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Handoff::Queued,
                Ok(Some(status)) => {
                    out!(
                        "Local queue returned {status}. Check pair log --pair {}",
                        self.ch.id
                    );
                    return Handoff::Failed;
                }
                Err(_) => break "status unavailable",
                Ok(None) => {}
            }
            if STOP.load(Ordering::Relaxed) {
                break "interrupted";
            }
            if start.elapsed() >= timeout {
                break "timed out";
            }
            if !end_notice && checked.elapsed() >= TICK {
                let state = match self.current() {
                    Ok(s) if s.ended.is_none() => s,
                    _ => break "bridge stopped",
                };
                // A prior wake may have used five seconds before the peer
                // learned of finish. Leave time for final receipts and close,
                // even if finish arrived while this command was running.
                if state.chat.finishing {
                    timeout = Duration::from_secs(2);
                }
                checked = Instant::now();
            }
            sleep(Duration::from_millis(15));
        };
        let _ = child.kill();
        // The queue may have exited successfully since the last try_wait.
        if child.wait().is_ok_and(|status| status.success()) {
            return Handoff::Queued;
        }
        // The tool may already have enqueued the preview. Keep the
        // original persisted intent so it will never be attempted again.
        out!(
            "Local queue {reason}. Handoff unconfirmed. Check pair log --pair {}",
            self.ch.id
        );
        Handoff::Dispatching
    }
}
