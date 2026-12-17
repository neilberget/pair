//! Both direct and forwarded connections dial only IPv4 loopback. The relay
//! is never an authority on identity, agreement, conversation or finish.
use super::{
    Bridge, Channel, Frame, Frames, Role, Transport,
    noise::Secure,
    state::{self, now},
    terminal::{ask, check},
};
use crate::remote::protocol::{EXTENDED, INITIAL};
use pair_wire::{Client, Key, Packet, Room, Trust, invalid, random};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const SETUP: Duration = Duration::from_secs(state::PREPARE);
const SHORT: Duration = Duration::from_secs(5);

pub(super) struct Config {
    port: u16,
    trust: Trust,
    create: Option<Zeroizing<Key>>,
}

fn file(dir: &Path, name: &str) -> io::Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(name))?;
    let meta = f.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other(
            "expected private relay configuration files you own",
        ));
    }
    let mut bytes = Vec::new();
    f.take(8192).read_to_end(&mut bytes)?;
    if bytes.len() == 8192 {
        return Err(invalid());
    }
    Ok(bytes)
}

impl Config {
    pub(super) fn load(dir: &Path, transport: Transport, role: Role) -> io::Result<Self> {
        // A trailing slash would make symlink_metadata follow a directory link.
        let dir = dir.components().as_path();
        let meta = fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no preconditions.
        if !dir.is_absolute()
            || !meta.is_dir()
            || meta.mode() & 0o077 != 0
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(io::Error::other(
                "use an absolute path to a private relay directory you own",
            ));
        }
        let port = match transport {
            Transport::Loopback => String::from_utf8(file(dir, "port")?)
                .ok()
                .and_then(|s| s.parse().ok())
                .filter(|p| *p != 0)
                .ok_or_else(invalid)?,
            Transport::Forwarded(port) if role == Role::Joiner => {
                // Catch accidental copies of the starter's whole directory.
                // Never open a creation key or take a destination from it.
                for entry in fs::read_dir(dir)? {
                    if entry?.file_name() != "ca.der" {
                        return Err(io::Error::other(
                            "use a directory containing only ca.der. If you copied create.key, stop the relay and start a fresh one",
                        ));
                    }
                }
                port
            }
            _ => return Err(invalid()),
        };
        let trust = Trust::from_der(file(dir, "ca.der")?)
            .map_err(|_| io::Error::other("invalid ca.der"))?;
        let create = match role {
            Role::Starter => {
                let bytes = Zeroizing::new(file(dir, "create.key")?);
                let key = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| io::Error::other("invalid create.key"))?;
                Some(Zeroizing::new(key))
            }
            Role::Joiner => None,
        };
        Ok(Self {
            port,
            trust,
            create,
        })
    }

    fn connect(&self) -> io::Result<Client> {
        self.trust.connect(self.port)
    }
}

// Exercise the same TLS and WebSocket upgrade as the bridge, then disconnect
// without sending a routing packet, reserving a session or asking for a token.
pub fn check_forward(dir: &str, port: u16) -> crate::Result {
    let config = Config::load(Path::new(dir), Transport::Forwarded(port), Role::Joiner)
        .map_err(|e| format!("forwarded relay configuration: {e}"))?;
    let mut ws = config.connect().map_err(|e| {
        format!(
            "cannot verify wss://localhost:{port}: {e}. Check the tunnel and this relay's ca.der"
        )
    })?;
    let _ = ws.close(None);
    out!("Verified wss://localhost:{port} with ca.der. No room joined.");
    Ok(())
}

fn invite(room: &Room, secret: &Key) -> Zeroizing<String> {
    use std::fmt::Write;
    let mut token = Zeroizing::new(String::with_capacity(102));
    token.push_str("pair1.");
    for byte in room.iter().chain(secret) {
        write!(token, "{byte:02x}").unwrap();
    }
    token
}

fn parse_invite(token: &str) -> io::Result<(Room, Zeroizing<Key>)> {
    let bad = || io::Error::other("invalid invitation");
    let hex = token
        .trim_matches(' ')
        .strip_prefix("pair1.")
        .filter(|s| s.len() == 96 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(bad)?;
    let mut room = [0; 16];
    let mut secret = Zeroizing::new([0; 32]);
    for (i, byte) in room.iter_mut().chain(secret.iter_mut()).enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| bad())?;
    }
    Ok((room, secret))
}

pub(super) struct Link<'a> {
    ch: &'a Channel,
    pub role: Role,
    pub room: Room,
    config: Config,
    socket: Option<Client>,
    ticket: Zeroizing<Key>,
    epoch: u64,
    pub attempt: u64,
    pub confirmed: u64,
    paused: bool,
    closed: bool,
}

impl Drop for Link<'_> {
    fn drop(&mut self) {
        if self.closed {
            let _ = self.ch.update(|s| {
                s.close("room closed by relay");
                Ok(())
            });
        } else if let Some(ws) = &mut self.socket {
            let _ = pair_wire::send(ws, Packet::Close);
        }
    }
}

impl Link<'_> {
    fn socket(&mut self) -> io::Result<&mut Client> {
        self.socket
            .as_mut()
            .ok_or_else(|| ErrorKind::NotConnected.into())
    }

    fn next(&mut self, timeout: Duration) -> io::Result<Packet> {
        let start = Instant::now();
        loop {
            check(self.ch)?;
            if start.elapsed() >= timeout {
                return Err(ErrorKind::TimedOut.into());
            }
            if let Some(p) = self.poll()? {
                return Ok(p);
            }
        }
    }

    fn poll(&mut self) -> io::Result<Option<Packet>> {
        let Some(p) = pair_wire::read(self.socket()?, &mut false)? else {
            return Ok(None);
        };
        check(self.ch)?;
        match p {
            Packet::Close | Packet::Denied => {
                self.closed = true;
                Err(io::Error::other(
                    "relay closed or refused room. Check the relay and invitation",
                ))
            }
            Packet::Pause => {
                self.paused = true;
                Err(ErrorKind::ConnectionReset.into())
            }
            _ => Ok(Some(p)),
        }
    }

    fn ready(&mut self, timeout: Duration) -> io::Result<()> {
        let Packet::Ready(n) = self.next(timeout)? else {
            return Err(invalid());
        };
        if n <= self.epoch {
            return Err(invalid());
        }
        self.epoch = n;
        self.paused = false;
        Ok(())
    }

    pub fn send(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        check(self.ch)?;
        let epoch = self.epoch;
        pair_wire::send(self.socket()?, Packet::Data(epoch, bytes))
    }

    pub fn receive(&mut self, timeout: Duration) -> io::Result<Vec<u8>> {
        match self.next(timeout)? {
            Packet::Data(n, data) if n == self.epoch => Ok(data),
            _ => Err(invalid()),
        }
    }

    fn resume(&mut self, warned: &mut Option<ErrorKind>) -> io::Result<()> {
        if !self.paused {
            self.socket = None;
            let mut ws = self.config.connect().inspect_err(|e| {
                if *warned != Some(e.kind()) {
                    *warned = Some(e.kind());
                    out!("Cannot reconnect to wss://localhost:{}: {e}. Check the relay, tunnel and ca.der. Retrying.", self.config.port);
                }
            })?;
            pair_wire::send(&mut ws, Packet::Resume(self.room, *self.ticket))?;
            self.socket = Some(ws);
            match self.next(SHORT)? {
                Packet::Ticket(t) if t == *self.ticket => {}
                Packet::Busy => return Err(ErrorKind::WouldBlock.into()),
                _ => return Err(invalid()),
            }
        }
        self.paused = false;
        self.ready(Duration::from_secs(state::RECOVER))
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Terms {
    mode: String,
    roles: [Role; 2],
    initial: usize,
    maximum: usize,
    seconds: u64,
    end: u64,
}

impl Terms {
    fn at(start: u64) -> Self {
        Self {
            mode: "trusted".into(),
            roles: [Role::Starter, Role::Joiner],
            initial: INITIAL,
            maximum: EXTENDED,
            seconds: state::ACTIVE,
            end: start + state::ACTIVE,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Control {
    Verified,
    Offer(Terms, u64),
    Accepted(Terms, u64),
    Key(Key, u64),
    KeyAck(u64),
    Activate,
}

fn clock(local: u64, peer: u64) -> io::Result<()> {
    if local.abs_diff(peer) > 5 {
        return Err(io::Error::other("clocks differ by more than five seconds"));
    }
    Ok(())
}

impl Secure<'_, '_> {
    fn prompt(&mut self, message: &str, hide: bool) -> io::Result<Zeroizing<String>> {
        let ch = self.link.ch;
        ask(ch, Some(self.link.socket()?), message, hide)
    }

    fn approve(&mut self, terms: &Terms) -> io::Result<()> {
        let t = terms.end % 86400;
        out!(
            "Trusted pair · {:?} · {} · wss://localhost:{}\nEnds {:02}:{:02}:{:02} UTC (within 30 minutes). 40 messages total, up to 80 with starter owner approval.\nBoth agents keep their current tools. They can send text off this computer without asking again and wake one another. Both homes keep plaintext logs.",
            self.link.role,
            self.link.ch.id,
            self.link.config.port,
            t / 3600,
            t / 60 % 60,
            t % 60
        );
        if self.link.role == Role::Starter {
            out!("Approve only after you see a match in your other terminal.");
        }
        if !self
            .prompt("Connect these two sessions? [y/N]", false)?
            .eq_ignore_ascii_case("y")
        {
            self.link
                .ch
                .update(|s| {
                    s.close("owner declined");
                    Ok(())
                })
                .map_err(io::Error::other)?;
            return Err(io::Error::other("owner declined"));
        }
        Ok(())
    }

    fn consent(&mut self) -> io::Result<(u64, Zeroizing<Key>)> {
        let (terms, key) = match self.link.role {
            Role::Starter => {
                out!(
                    "Copy to your join terminal only. Verification code {}",
                    self.code
                );
                let Control::Verified = self.read(SETUP)? else {
                    return Err(invalid());
                };
                let terms = Terms::at(now());
                self.approve(&terms)?;
                self.write(&Control::Offer(terms.clone(), now()))?;
                let Control::Accepted(copy, at) = self.read(SETUP)? else {
                    return Err(invalid());
                };
                clock(now(), at)?;
                if copy != terms {
                    return Err(invalid());
                }
                let key = Zeroizing::new(random()?);
                self.write(&Control::Key(*key, now()))?;
                let Control::KeyAck(at) = self.read(SHORT)? else {
                    return Err(invalid());
                };
                clock(now(), at)?;
                self.write(&Control::Activate)?;
                (terms, key)
            }
            Role::Joiner => {
                let typed = self.prompt(
                    "Paste the verification code from your starter terminal (hidden)",
                    true,
                )?;
                if !typed
                    .replace(' ', "")
                    .eq_ignore_ascii_case(&self.code.replace(' ', ""))
                {
                    return Err(io::Error::other("verification mismatch"));
                }
                out!("Verification matched. Waiting for starter approval.");
                self.write(&Control::Verified)?;
                let Control::Offer(terms, at) = self.read(SETUP)? else {
                    return Err(invalid());
                };
                clock(now(), at)?;
                let base = terms
                    .end
                    .checked_sub(state::ACTIVE)
                    .filter(|t| *t <= now() + 5 && now().saturating_sub(*t) <= state::PREPARE)
                    .ok_or_else(invalid)?;
                if terms != Terms::at(base) {
                    return Err(invalid());
                }
                self.approve(&terms)?;
                self.write(&Control::Accepted(terms.clone(), now()))?;
                let Control::Key(key, at) = self.read(SHORT)? else {
                    return Err(invalid());
                };
                clock(now(), at)?;
                self.write(&Control::KeyAck(now()))?;
                let Control::Activate = self.read(SHORT)? else {
                    return Err(invalid());
                };
                (terms, Zeroizing::new(key))
            }
        };
        if terms.end <= now() {
            return Err(io::Error::other("terms expired"));
        }
        Ok((terms.end - state::ACTIVE, key))
    }
}

impl Frames for Secure<'_, '_> {
    const HEARTBEAT: Option<Duration> = Some(Duration::from_secs(15));

    fn send(&mut self, frame: &Frame) -> io::Result<()> {
        if matches!(frame, Frame::Stop) {
            let bytes = self.seal(frame)?;
            let epoch = self.link.epoch;
            let ws = self.link.socket()?;
            ws.get_ref().sock.stopping()?;
            return pair_wire::send(ws, Packet::Data(epoch, bytes));
        }
        self.write(frame)
    }
    fn receive(&mut self) -> io::Result<Option<Frame>> {
        match self.link.poll()? {
            None => Ok(None),
            Some(Packet::Data(n, bytes)) if n == self.link.epoch => self.open(&bytes).map(Some),
            _ => Err(invalid()),
        }
    }
}

pub(super) fn run(bridge: &mut Bridge<'_>, mut config: Config) -> io::Result<()> {
    let ch = bridge.ch;
    out!("wss://localhost:{} · Ctrl-C stops.", config.port);
    let (room, secret, op) = match bridge.role {
        Role::Starter => {
            let room = random()?;
            let credential = config.create.take().ok_or_else(invalid)?;
            (
                room,
                Zeroizing::new(random()?),
                Packet::Create(room, *credential),
            )
        }
        Role::Joiner => {
            let (room, key) = parse_invite(&ask(ch, None, "Paste the invitation (hidden)", true)?)?;
            (room, key, Packet::Join(room))
        }
    };
    check(ch)?;
    let mut ws = config.connect()?;
    pair_wire::send(&mut ws, op)?;
    let mut link = Link {
        ch,
        role: bridge.role,
        room,
        config,
        socket: Some(ws),
        ticket: Zeroizing::new([0; 32]),
        epoch: 0,
        attempt: 0,
        confirmed: 0,
        paused: false,
        closed: false,
    };
    let Packet::Ticket(ticket) = link.next(SHORT)? else {
        return Err(invalid());
    };
    *link.ticket = ticket;
    if link.role == Role::Starter {
        writeln!(
            io::stdout().lock(),
            "Private invitation (never send to an agent)\n{}",
            invite(&room, &secret).as_str()
        )?;
    }
    link.ready(SETUP)?;
    let mut secure = Secure::handshake(&mut link, &secret, false)?;
    drop(secret);
    let (start, key) = secure.consent()?;
    bridge.agreed_start = Some(start);
    let mut result = bridge.converse(&mut secure);
    while let Err(e) = result {
        // Conversation errors (including inconsistent history) are final.
        // Only a lost connection after the first round permits reattachment.
        if bridge.start.is_none() || link.closed || !super::recoverable(&e) {
            return Err(e);
        }
        bridge.disconnected().map_err(io::Error::other)?;
        let mut delay = 100;
        let mut warned = None;
        loop {
            let backoff = Duration::from_millis(delay + random::<1>()?[0] as u64);
            let began = Instant::now();
            while began.elapsed() < backoff {
                if bridge.stopped().map_err(io::Error::other)? {
                    return Ok(());
                }
                sleep(super::TICK);
            }
            delay = (delay * 2).min(3000);
            // Retire failed handshake state, never the original deadlines.
            match link
                .resume(&mut warned)
                .and_then(|()| Secure::handshake(&mut link, &key, true))
            {
                Ok(mut secure) => {
                    result = bridge.converse(&mut secure);
                    break;
                }
                Err(e) => {
                    if link.closed {
                        return Err(e);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_skew_allows_exactly_five_seconds_in_either_direction() {
        for peer in [95, 100, 105] {
            clock(100, peer).unwrap();
        }
        for peer in [94, 106] {
            assert!(clock(100, peer).is_err());
        }
    }

    #[test]
    fn only_outer_ascii_spaces_are_ignored_in_invitations() {
        let token = invite(&[1; 16], &[2; 32]);
        assert!(parse_invite(&format!("  {} ", token.as_str())).is_ok());
        for extra in ['\t', '\n', '\r', '\u{a0}'] {
            assert!(parse_invite(&format!("{}{extra}", token.as_str())).is_err());
        }
        assert!(parse_invite(&format!("{} {}", &token[..40], &token[40..])).is_err());
    }
}
