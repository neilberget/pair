//! A name remembers a verified local route to one running relay. It never
//! identifies a peer or grants consent. Reuse checks both the files on disk
//! and the live endpoint against the original certificate before claiming.
use crate::{
    Result,
    store::{self, at},
};
use pair_wire::{Client, Trust, invalid};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedRoute {
    dir: PathBuf,
    forwarded: bool,
    port: u16,
    ca: Vec<u8>,
}

// Parse the CA once, before claiming a session. Reconnects reuse the same
// trust anchor. Only the public route data above is ever written to disk.
pub(super) struct Route {
    saved: SavedRoute,
    trust: Trust,
}

fn private(meta: &fs::Metadata) -> bool {
    // SAFETY: geteuid has no preconditions.
    meta.mode() & 0o077 == 0 && meta.uid() == unsafe { libc::geteuid() }
}

fn read(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || !private(&meta) {
        return Err(io::Error::other(
            "expected private relay configuration files you own",
        ));
    }
    let mut bytes = Vec::new();
    f.take(limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 == limit {
        return Err(invalid());
    }
    Ok(bytes)
}

impl Route {
    pub fn pin(&self) -> SavedRoute {
        self.saved.clone()
    }

    pub fn reopen(name: &str, original: &SavedRoute) -> Result<Self> {
        let route = Self::saved(name)?;
        if route.saved != *original {
            return Err("saved route changed. Start a new pair".into());
        }
        route.describe();
        route.check()?;
        Ok(route)
    }

    pub fn load(dir: &Path, forwarded: Option<u16>) -> io::Result<Self> {
        // A trailing slash would otherwise dereference a directory symlink.
        let dir = dir.components().as_path();
        let meta = fs::symlink_metadata(dir)?;
        if !dir.is_absolute() || !meta.is_dir() || !private(&meta) {
            return Err(io::Error::other(
                "use an absolute path to a private relay directory you own",
            ));
        }
        let dir = dir.canonicalize()?;
        let port = match forwarded {
            None => String::from_utf8(read(&dir.join("port"), 8192)?)
                .ok()
                .and_then(|s| s.parse().ok())
                .filter(|p| *p != 0)
                .ok_or_else(invalid)?,
            Some(0) => return Err(invalid()),
            Some(port) => {
                // Never open a creation key or take a destination from it.
                for entry in fs::read_dir(&dir)? {
                    if entry?.file_name() != "ca.der" {
                        return Err(io::Error::other(
                            "use a directory containing only ca.der. If you copied create.key, stop the relay and start a fresh one",
                        ));
                    }
                }
                port
            }
        };
        let ca = read(&dir.join("ca.der"), 8192)?;
        let trust = Trust::from_der(ca.clone()).map_err(|_| io::Error::other("invalid ca.der"))?;
        Ok(Self {
            saved: SavedRoute {
                ca,
                forwarded: forwarded.is_some(),
                dir,
                port,
            },
            trust,
        })
    }

    pub fn port(&self) -> u16 {
        self.saved.port
    }

    pub fn forwarded(&self) -> bool {
        self.saved.forwarded
    }

    pub fn describe(&self) {
        let flag = if self.forwarded() {
            "--forwarded"
        } else {
            "--loopback"
        };
        out!(
            "{flag} {:?} · wss://localhost:{}",
            self.saved.dir,
            self.port()
        );
    }

    // Never part of a serialized Route. Only the local relay side has this file.
    pub fn credential(&self) -> Result<Zeroizing<pair_wire::Key>> {
        if self.forwarded() {
            return Err("a forwarded route can only join".into());
        }
        let path = self.saved.dir.join("create.key");
        let bytes = Zeroizing::new(at(&path, read(&path, 8192))?);
        bytes
            .as_slice()
            .try_into()
            .map(Zeroizing::new)
            .map_err(|_| "invalid create.key".into())
    }

    pub fn connect(&self) -> io::Result<Client> {
        self.trust.connect(self.port())
    }

    // Disconnect after the WebSocket upgrade without sending a routing packet.
    pub fn check(&self) -> Result {
        let port = self.port();
        let mut ws = self.connect().map_err(|e| {
            format!("cannot verify wss://localhost:{port}: {e}. Check the tunnel and this relay's ca.der")
        })?;
        let _ = ws.close(None);
        out!("Verified wss://localhost:{port} with ca.der. No room joined.");
        Ok(())
    }

    pub fn save(&self, name: &str) -> Result {
        let path = location(name, true)?;
        if path.symlink_metadata().is_ok() {
            return Err(exists(name));
        }
        if !self.forwarded() {
            self.credential()?;
        }
        self.check()?;
        let data = serde_json::to_vec(&self.saved).map_err(|e| e.to_string())?;
        let _lock = store::registry_lock()?;
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| match e.kind() {
                ErrorKind::AlreadyExists => exists(name),
                _ => format!("cannot save route {name}: {e}"),
            })?;
        if let Err(e) = f.write_all(&data).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&path);
            return Err(format!("cannot save route {name}: {e}"));
        }
        let verb = if self.forwarded() { "join" } else { "start" };
        out!(
            "Saved route {name}. After the agent prepares, run pair remote {verb} --via {name} with this build."
        );
        Ok(())
    }

    pub fn saved(name: &str) -> Result<Self> {
        let path = location(name, false)?;
        let saved: SavedRoute = {
            let _lock = store::registry_lock()?;
            // Allow for JSON encoding of the bounded DER and the directory.
            let data = read(&path, 65536).map_err(|e| missing(name, e))?;
            store::parse(&path, &data)?
        };
        let current = Self::load(&saved.dir, saved.forwarded.then_some(saved.port))
            .map_err(|e| format!("check the directory for route {name} {:?}: {e}", saved.dir))?;
        if current.saved != saved {
            return Err(format!(
                "route {name} changed. Check the relay, port and ca.der. To replace it, run pair remote forget {name} and save again"
            ));
        }
        out!("Using saved route {name}.");
        Ok(current)
    }
}

fn exists(name: &str) -> String {
    format!("route {name} already exists. To replace it, run pair remote forget {name} first")
}

fn missing(name: &str, e: io::Error) -> String {
    if e.kind() == ErrorKind::NotFound {
        format!("no saved route {name} in this home. Check the name or run pair remote save first")
    } else {
        format!("cannot read route {name}: {e}")
    }
}

fn location(name: &str, create: bool) -> Result<PathBuf> {
    if !(1..=48).contains(&name.len())
        || !name.as_bytes()[0].is_ascii_lowercase()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("use a route name starting with a lowercase letter, up to 48 lowercase letters, digits or hyphens".into());
    }
    let dir = if create {
        store::make_root()?
    } else {
        store::root()?
    }
    .join("routes");
    if create {
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            r => at(&dir, r)?,
        }
    }
    let meta = dir.symlink_metadata().map_err(|e| missing(name, e))?;
    if !meta.is_dir() || !private(&meta) {
        return Err("expected a private routes directory you own".into());
    }
    Ok(dir.join(format!("{name}.json")))
}

pub(super) fn forget(name: &str) -> Result {
    let path = location(name, false)?;
    let _lock = store::registry_lock()?;
    let meta = path.symlink_metadata().map_err(|e| missing(name, e))?;
    if !meta.is_file() || !private(&meta) {
        return Err("expected a private route file you own".into());
    }
    at(&path, fs::remove_file(&path))?;
    out!("Forgot route {name}. Running bridges and relay files are unchanged.");
    Ok(())
}
