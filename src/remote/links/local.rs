//! Private pilot credentials and per-link state. Nothing in links/ is a
//! local pair's meta.json. The CLI holds a Record only for one operation.
use crate::Result;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    cell::RefCell,
    ffi::{CStr, CString},
    fs::{File, OpenOptions},
    io::{self, ErrorKind, Read, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};
use zeroize::Zeroizing;

const DIRECTORY: &str = "use real directories you own under HOME, writable only by you";
const PROFILE: &str = "invalid ~/.config/pair/links.json. Use a private file you own, mode 0600";
const STATE: &str = "missing or invalid private link record. Check the local handle";
const SAVE: &str = "could not save the private link record";
const LIMIT: usize = 64 * 1024;

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

// Each name is a single fixed component or is built from a validated handle.
// Relative operations stay pinned to a checked directory across renames.
fn open_at(dir: &File, name: &CStr, flags: i32) -> io::Result<File> {
    let flags = flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: name is NUL-terminated, dir is live and mode is promoted for C varargs.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600_u32) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn unlink(dir: &File, name: &CStr) -> io::Result<()> {
    // SAFETY: name is NUL-terminated and dir is live.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn ours(meta: &std::fs::Metadata) -> bool {
    // SAFETY: geteuid has no preconditions.
    meta.uid() == unsafe { libc::geteuid() }
}

fn directory(home: &Path, parts: &[&CStr], create: bool) -> Result<Option<File>> {
    if !home.is_absolute() || home.components().any(|part| part == Component::ParentDir) {
        return Err(DIRECTORY.into());
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(home.canonicalize().map_err(|_| DIRECTORY)?)
        .map_err(|_| DIRECTORY)?;
    for index in 0..=parts.len() {
        let meta = dir.metadata().map_err(|_| DIRECTORY)?;
        if !ours(&meta) || meta.mode() & 0o022 != 0 {
            return Err(DIRECTORY.into());
        }
        let Some(name) = parts.get(index) else { break };
        let open = || open_at(&dir, name, libc::O_RDONLY | libc::O_DIRECTORY);
        dir = match open() {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                // SAFETY: name is NUL-terminated and dir is live.
                if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) } != 0
                    && io::Error::last_os_error().kind() != ErrorKind::AlreadyExists
                {
                    return Err(DIRECTORY.into());
                }
                open().map_err(|_| DIRECTORY)?
            }
            Err(_) => return Err(DIRECTORY.into()),
        };
    }
    Ok(Some(dir))
}

fn private(file: &File) -> bool {
    file.metadata()
        .is_ok_and(|m| m.is_file() && ours(&m) && m.nlink() == 1 && m.mode() & 0o7777 == 0o600)
}

fn contents(file: &File, limit: usize, error: &str) -> Result<Zeroizing<Vec<u8>>> {
    if !private(file) {
        return Err(error.into());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(limit + 1));
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.len() > limit {
        return Err(error.into());
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub origin: String,
    pub creator: Option<String>,
}

pub(super) fn profile() -> Result<Option<Profile>> {
    profile_at(&home()?)
}

fn profile_at(home: &Path) -> Result<Option<Profile>> {
    let Some(dir) = directory(home, &[c".config", c"pair"], false)? else {
        return Ok(None);
    };
    let file = match open_at(&dir, c"links.json", libc::O_RDONLY) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(PROFILE.into()),
    };
    let bytes = contents(&file, 8192, PROFILE)?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(PROFILE.into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| PROFILE.into())
}

pub(super) struct Record {
    dir: File,
    name: CString,
    tmp: CString,
    locked: RefCell<File>,
}

const NEW: i32 = libc::O_RDWR | libc::O_CREAT | libc::O_EXCL;

impl Record {
    pub(super) fn create(handle: &str) -> Result<Self> {
        Self::at(&home()?, handle, true)
    }

    pub(super) fn open(handle: &str) -> Result<Self> {
        Self::at(&home()?, handle, false)
    }

    fn at(home: &Path, handle: &str, create: bool) -> Result<Self> {
        if handle.len() != 17
            || !handle
                .strip_prefix('l')
                .is_some_and(|s| s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
        {
            return Err("invalid local link handle".into());
        }
        let dir =
            directory(home, &[c".local", c"state", c"pair", c"links"], create)?.ok_or(STATE)?;
        if dir.metadata().map_err(|_| DIRECTORY)?.mode() & 0o777 != 0o700 {
            return Err("use mode 0700 for ~/.local/state/pair/links".into());
        }
        let name = CString::new(format!("{handle}.json")).map_err(|_| STATE)?;
        let tmp = CString::new(format!(".{handle}.json.tmp")).map_err(|_| STATE)?;
        loop {
            let file =
                open_at(&dir, &name, if create { NEW } else { libc::O_RDWR }).map_err(|_| {
                    if create {
                        "could not reserve a new link handle"
                    } else {
                        STATE
                    }
                })?;
            if !file.metadata().is_ok_and(|m| m.is_file() && ours(&m)) {
                return Err(STATE.into());
            }
            file.lock().map_err(|_| STATE)?;
            // A writer may have replaced or removed this inode as we waited.
            // Reopen the current one under its own lock, never read stale keys.
            if !create && file.metadata().map_err(|_| STATE)?.nlink() == 0 {
                continue;
            }
            let record = Self {
                dir,
                name,
                tmp,
                locked: RefCell::new(file),
            };
            record.current()?;
            if !create {
                record.discard_interrupted_write()?;
            }
            return Ok(record);
        }
    }

    fn current(&self) -> Result {
        self.check_file(&self.name, &self.locked.borrow())
    }

    fn check_file(&self, name: &CStr, file: &File) -> Result {
        let path = open_at(&self.dir, name, libc::O_RDONLY).map_err(|_| STATE)?;
        let held = file.metadata().map_err(|_| STATE)?;
        let now = path.metadata().map_err(|_| STATE)?;
        if !private(&path) || (held.dev(), held.ino()) != (now.dev(), now.ino()) {
            return Err(STATE.into());
        }
        Ok(())
    }

    // A killed writer may leave a second copy of the keys. Only the locked
    // record owns this scratch name. Never promote a partial write.
    fn discard_interrupted_write(&self) -> Result {
        let file = match open_at(&self.dir, &self.tmp, libc::O_RDWR) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(STATE.into()),
        };
        file.try_lock().map_err(|_| STATE)?;
        self.check_file(&self.tmp, &file)?;
        unlink(&self.dir, &self.tmp).map_err(|_| STATE.into())
    }

    pub(super) fn read<T: DeserializeOwned>(&self) -> Result<T> {
        self.current()?;
        let mut file = self.locked.borrow_mut();
        file.rewind().map_err(|_| STATE)?;
        let bytes = contents(&file, LIMIT, STATE)?;
        serde_json::from_slice(&bytes).map_err(|_| STATE.into())
    }

    pub(super) fn save<T: Serialize>(&self, value: &T) -> Result {
        let bytes = Zeroizing::new(serde_json::to_vec(value).map_err(|_| SAVE)?);
        if bytes.len() > LIMIT {
            return Err(SAVE.into());
        }
        let mut file = open_at(&self.dir, &self.tmp, NEW).map_err(|_| SAVE)?;
        let publish = || -> Result {
            // Lock the replacement before publishing it. Readers always
            // serialize with us, regardless of which inode they opened.
            file.lock().map_err(|_| SAVE)?;
            if !private(&file) {
                return Err(SAVE.into());
            }
            file.write_all(&bytes)
                .and_then(|_| file.sync_all())
                .map_err(|_| SAVE)?;
            self.current()?;
            self.check_file(&self.tmp, &file)?;
            let dir = self.dir.as_raw_fd();
            // SAFETY: both names are NUL-terminated and dir is live.
            if unsafe { libc::renameat(dir, self.tmp.as_ptr(), dir, self.name.as_ptr()) } != 0 {
                return Err(SAVE.into());
            }
            *self.locked.borrow_mut() = file;
            Ok(())
        };
        if let Err(error) = publish() {
            let _ = unlink(&self.dir, &self.tmp);
            return Err(error);
        }
        self.dir.sync_all().map_err(|_| SAVE.into())
    }

    pub(super) fn remove(self) -> Result {
        self.current()?;
        unlink(&self.dir, &self.name)
            .and_then(|_| self.dir.sync_all())
            .map_err(|_| "could not remove the private link record".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, DirBuilder, Permissions},
        os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    const HANDLE: &str = "l0123456789abcdef";
    const GOOD: &str = r#"{"origin":"https://pair.example","creator":"synthetic"}"#;

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "pair-link-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0
                .join(".local/state/pair/links")
                .join(format!("{HANDLE}.json"))
        }
        fn record(&self, create: bool) -> Result<Record> {
            Record::at(&self.0, HANDLE, create)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn mode(path: &Path, permissions: u32) {
        fs::set_permissions(path, Permissions::from_mode(permissions)).unwrap();
    }

    #[test]
    fn optional_profile_is_read_only_strict_and_does_not_leak_json() {
        let home = Home::new();
        assert!(profile_at(&home.0).unwrap().is_none());
        assert!(!home.0.join(".config").exists());
        let dir = home.0.join(".config/pair");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        let file = dir.join("links.json");
        fs::write(&file, GOOD).unwrap();
        mode(&file, 0o600);
        let p = profile_at(&home.0).unwrap().unwrap();
        assert_eq!(p.origin, "https://pair.example");
        assert_eq!(p.creator.as_deref(), Some("synthetic"));
        fs::write(&file, r#"{"origin":"https://pair.example"}"#).unwrap();
        assert!(profile_at(&home.0).unwrap().unwrap().creator.is_none());
        for invalid in [
            r#"{"origin":"a","synthetic":"b"}"#,
            r#"{"origin":"a","origin":"synthetic"}"#,
            r#"["a","synthetic"]"#,
            &format!(r#"{{"origin":"{}"}}"#, "x".repeat(8193)),
        ] {
            fs::write(&file, invalid).unwrap();
            assert_eq!(profile_at(&home.0).err().unwrap(), PROFILE);
        }
        fs::write(&file, GOOD).unwrap();
        mode(&file, 0o640);
        assert!(profile_at(&home.0).is_err());
        mode(&file, 0o600);
        mode(&dir, 0o770);
        assert!(profile_at(&home.0).is_err());
        mode(&dir, 0o700);
        fs::rename(&file, dir.join("other")).unwrap();
        symlink("other", &file).unwrap();
        assert!(profile_at(&home.0).is_err());
    }

    #[test]
    fn trust_home_but_never_follow_a_link_below_it() {
        let outer = Home::new();
        let home = Home::new();
        let alias = outer.0.join("alias");
        symlink(&home.0, &alias).unwrap();
        assert!(profile_at(&alias).unwrap().is_none());
        assert!(profile_at(&alias.join("..")).is_err());
        symlink(&outer.0, home.0.join(".config")).unwrap();
        symlink(&outer.0, home.0.join(".local")).unwrap();
        assert!(profile_at(&alias).is_err());
        assert!(home.record(true).is_err());
        assert!(!outer.0.join("state").exists());
        assert!(!outer.0.join("pair").exists());
    }

    #[test]
    fn private_reservation_atomic_update_and_cleanup() {
        let home = Home::new();
        for bad in [
            "",
            "l0123456789abcdeF",
            "../0123456789abcd",
            "l0000",
            "l0123456789abcdef/",
        ] {
            assert!(Record::at(&home.0, bad, true).is_err());
        }
        assert!(home.record(false).is_err());
        assert!(!home.0.join(".local").exists());
        let file = home.path();
        let dir = file.parent().unwrap();
        let r = home.record(true).unwrap();
        assert_eq!(fs::metadata(dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert!(home.record(true).is_err());
        assert!(r.read::<String>().is_err());
        r.save(&"initial").unwrap();
        let first = fs::metadata(&file).unwrap().ino();
        r.save(&"updated").unwrap();
        assert_ne!(fs::metadata(&file).unwrap().ino(), first);
        assert!(r.save(&"x".repeat(LIMIT)).is_err());
        assert_eq!(r.read::<String>().unwrap(), "updated");
        assert_eq!(r.read::<String>().unwrap(), "updated");
        drop(r);
        let r = home.record(false).unwrap();
        assert_eq!(r.read::<String>().unwrap(), "updated");
        r.remove().unwrap();
        assert!(home.record(false).is_err());
        home.record(true).unwrap().remove().unwrap();
        assert_eq!(dir.read_dir().unwrap().count(), 0);
    }

    #[test]
    fn a_killed_writer_cannot_publish_a_partial_record_or_strand_keys_after_end() {
        let home = Home::new();
        let r = home.record(true).unwrap();
        r.save(&"committed").unwrap();
        let mut tmp = open_at(&r.dir, &r.tmp, NEW).unwrap();
        tmp.write_all(b"partial").unwrap();
        drop(tmp);
        drop(r);
        let recovered = home.record(false).unwrap();
        assert_eq!(recovered.read::<String>().unwrap(), "committed");
        recovered.remove().unwrap();
        assert_eq!(home.path().parent().unwrap().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn never_write_through_links_or_replace_a_foreign_record() {
        let home = Home::new();
        let r = home.record(true).unwrap();
        let path = home.path();
        let dir = path.parent().unwrap();
        let other = home.0.join("other");
        fs::write(&other, b"untouched").unwrap();
        mode(&other, 0o600);
        let tmp = dir.join(format!(".{HANDLE}.json.tmp"));
        symlink(&other, &tmp).unwrap();
        assert!(r.save(&"blocked").is_err());
        fs::remove_file(tmp).unwrap();
        fs::rename(&path, dir.join("old")).unwrap();
        symlink(&other, &path).unwrap();
        assert!(r.save(&"blocked").is_err());
        assert!(r.remove().is_err());
        assert!(home.record(false).is_err());
        fs::remove_file(&path).unwrap();
        fs::hard_link(&other, &path).unwrap();
        assert!(home.record(false).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"untouched");
        fs::remove_file(&path).unwrap();
        fs::rename(dir.join("old"), &path).unwrap();
        mode(&path, 0o644);
        assert!(home.record(false).is_err());
        mode(&path, 0o600);
        mode(dir, 0o755);
        assert!(home.record(false).is_err());
    }

    #[test]
    fn concurrent_open_cannot_read_pre_approval_or_ended_keys() {
        let home = Home::new();
        for end in [false, true] {
            let lock = home.record(!end).unwrap();
            if !end {
                lock.save(&"pending").unwrap();
            }
            let home = &home;
            thread::scope(|scope| {
                let (tx, rx) = mpsc::channel();
                scope.spawn(move || {
                    let state = home.record(false).and_then(|r| r.read::<String>());
                    tx.send(state).unwrap();
                });
                assert_eq!(
                    rx.recv_timeout(Duration::from_millis(50)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                );
                if end {
                    lock.remove().unwrap();
                } else {
                    lock.save(&"approved").unwrap();
                    drop(lock);
                }
                let state = rx.recv_timeout(Duration::from_secs(3)).unwrap();
                if end {
                    assert!(state.is_err());
                } else {
                    assert_eq!(state.unwrap(), "approved");
                }
            });
        }
    }
}
