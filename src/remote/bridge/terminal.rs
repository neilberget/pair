//! Owner input only. Keep serving WebSocket pings and observe cancellation
//! while the owner is reading the prompts. Never use buffered stdin, which
//! could turn a multi-line paste into an approval.
use super::{Channel, Ordering, STOP, TICK};
use pair_wire::Client;
use std::{
    io::{self, Write},
    thread::sleep,
};
use zeroize::Zeroizing;

pub fn check(ch: &Channel) -> io::Result<()> {
    if STOP.load(Ordering::Relaxed) || ch.read().map_err(io::Error::other)?.ended.is_some() {
        return Err(io::Error::other("stopped or expired"));
    }
    Ok(())
}

struct Settings(libc::termios);
impl Drop for Settings {
    fn drop(&mut self) {
        // SAFETY: restore the saved attributes on the same descriptor.
        unsafe {
            libc::tcflush(0, libc::TCIFLUSH);
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
    }
}

pub fn ask(
    ch: &Channel,
    ws: Option<&mut Client>,
    prompt: &str,
    hide: bool,
) -> io::Result<Zeroizing<String>> {
    read_line(ws, prompt, hide, || check(ch))
}

// Selection happens before a channel is claimed. Use the same unbuffered
// terminal input and discard typed-ahead lines here too.
pub fn choose(prompt: &str) -> crate::Result<String> {
    read_line(None, prompt, false, || Ok(()))
        .map(|line| line.to_string())
        .map_err(|e| e.to_string())
}

pub(super) fn read_line(
    mut ws: Option<&mut Client>,
    prompt: &str,
    hide: bool,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<Zeroizing<String>> {
    check()?;
    let mut old = std::mem::MaybeUninit::uninit();
    // SAFETY: tcgetattr initializes the whole structure on success.
    if unsafe { libc::tcgetattr(0, old.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful tcgetattr above.
    let restore = Settings(unsafe { old.assume_init() });
    let mut hidden = restore.0;
    hidden.c_lflag |= libc::ICANON;
    if hide {
        hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
    }
    // SAFETY: valid settings from this terminal. Flush any typed-ahead input.
    // Never wait for output drain. A stalled terminal would also stop
    // WebSocket pongs and keep the terminal in hidden-input mode.
    if unsafe {
        libc::tcsetattr(0, libc::TCSANOW, &hidden) != 0 || libc::tcflush(0, libc::TCIFLUSH) != 0
    } {
        return Err(io::Error::last_os_error());
    }
    let mut out = io::stdout().lock();
    writeln!(out, "{prompt}")?;
    out.flush()?;
    let mut bytes = Zeroizing::new([0u8; 128]);
    loop {
        check()?;
        let mut p = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one live pollfd, nonblocking.
        let ready = unsafe { libc::poll(&mut p, 1, 0) };
        if ready < 0 {
            return Err(io::Error::last_os_error());
        }
        if ready > 0 {
            if p.revents != libc::POLLIN {
                return Err(io::Error::other("owner terminal closed"));
            }
            // SAFETY: bounded write into a live array. Canonical input is one line.
            let n = unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) };
            if n < 1 || bytes[n as usize - 1] != b'\n' {
                return Err(io::Error::other("expected one short line"));
            }
            drop(restore);
            check()?;
            let line =
                std::str::from_utf8(&bytes[..n as usize - 1]).map_err(|_| pair_wire::invalid())?;
            return Ok(Zeroizing::new(line.to_owned()));
        }
        if let Some(socket) = ws.as_mut() {
            if pair_wire::read(socket, &mut false)?.is_some() {
                return Err(io::Error::other("connection changed during confirmation"));
            }
        } else {
            sleep(TICK);
        }
    }
}
