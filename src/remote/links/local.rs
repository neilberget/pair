//! Private pilot credentials and per-link state. Nothing in links/ is a
//! local pair's meta.json. The CLI holds a Record only for one operation.
use super::login::Login;
use crate::Result;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    ffi::{CStr, CString},
    fs::{File, OpenOptions},
    io::{self, ErrorKind, Read, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
    time::Duration,
};
use zeroize::Zeroizing;

const DIRECTORY: &str = "use real directories you own under HOME, writable only by you";
const PROFILE: &str = "invalid ~/.config/pair/links.json. Use a private file you own, mode 0600";
const LOGIN: &str = "invalid ~/.config/pair/login.json. Use a private file you own, mode 0600";
const CONFIG: [&CStr; 2] = [c".config", c"pair"];
const SIGN_IN: &CStr = c"login.json";
const SCRATCH: &CStr = c".login.json.tmp";
const STATE: &str = "missing or invalid private link record. Check the local handle";
const GONE: &str = "no link with this handle here. If you ended that session, a late notice for it needs no action";
const SAVE: &str = "could not save the private link record";
const REMOVE: &str = "could not remove the private link record";
const LIMIT: usize = 64 * 1024;
const LINKS: [&CStr; 4] = [c".local", c"state", c"pair", c"links"];
// Allow for a two-hour link followed by a four-hour session, plus margin.
const ABANDONED: Duration = Duration::from_secs(7 * 60 * 60);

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
    // Name the directory to fix relative to HOME. The absolute path would put
    // the account name into text an agent reads.
    let bad = |depth: usize| {
        let at: String = parts[..depth]
            .iter()
            .flat_map(|part| ["/", part.to_str().unwrap_or("?")])
            .collect();
        format!("{DIRECTORY}. Check ~{at}")
    };
    if !home.is_absolute() || home.components().any(|part| part == Component::ParentDir) {
        return Err(bad(0));
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(home.canonicalize().map_err(|_| bad(0))?)
        .map_err(|_| bad(0))?;
    for index in 0..=parts.len() {
        let meta = dir.metadata().map_err(|_| bad(index))?;
        if !ours(&meta) || meta.mode() & 0o022 != 0 {
            return Err(bad(index));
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
                    return Err(bad(index + 1));
                }
                open().map_err(|_| bad(index + 1))?
            }
            Err(_) => return Err(bad(index + 1)),
        };
    }
    Ok(Some(dir))
}

fn links(home: &Path, create: bool) -> Result<Option<File>> {
    let Some(dir) = directory(home, &LINKS, create)? else {
        return Ok(None);
    };
    if dir.metadata().map_err(|_| DIRECTORY)?.mode() & 0o777 != 0o700 {
        return Err("use mode 0700 for ~/.local/state/pair/links".into());
    }
    Ok(Some(dir))
}

fn valid(handle: &str) -> bool {
    let hex = |s: &str| s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    handle.len() == 17 && handle.strip_prefix('l').is_some_and(hex)
}

// The record, its scratch copy while being rewritten, and the watcher's lock.
fn names(handle: &str) -> Result<[CString; 3]> {
    let name = |text: String| CString::new(text).map_err(|_| STATE);
    Ok([
        name(format!("{handle}.json"))?,
        name(format!(".{handle}.json.tmp"))?,
        name(format!("{handle}.watch"))?,
    ])
}

// The name still leads to this open file, and to nothing shared or foreign.
fn same(dir: &File, name: &CStr, file: &File) -> Result {
    let path = open_at(dir, name, libc::O_RDONLY).map_err(|_| STATE)?;
    let held = file.metadata().map_err(|_| STATE)?;
    let now = path.metadata().map_err(|_| STATE)?;
    if !private(&path) || (held.dev(), held.ino()) != (now.dev(), now.ino()) {
        return Err(STATE.into());
    }
    Ok(())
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
    config(home, c"links.json", PROFILE)
}

pub(super) fn login() -> Result<Option<Login>> {
    config(&home()?, SIGN_IN, LOGIN)
}

fn config<T: DeserializeOwned>(home: &Path, name: &CStr, error: &str) -> Result<Option<T>> {
    let Some(dir) = directory(home, &CONFIG, false)? else {
        return Ok(None);
    };
    optional(&dir, name, error)?
        .map(|file| parse_config(&file, error))
        .transpose()
}

fn optional(dir: &File, name: &CStr, error: &str) -> Result<Option<File>> {
    match open_at(dir, name, libc::O_RDONLY) {
        Ok(file) if private(&file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        _ => Err(error.into()),
    }
}

fn parse_config<T: DeserializeOwned>(file: &File, error: &str) -> Result<T> {
    let bytes = contents(file, 8192, error)?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(error.into());
    }
    serde_json::from_slice(&bytes).map_err(|_| error.into())
}

// Serialize changes even on first sign-in, when there is no file to lock.
// Logout takes just the credential it removed, so a slow revocation cannot
// erase a newer sign-in.
pub(super) fn update_login(login: Option<&Login>) -> Result<Option<Login>> {
    update_login_at(&home()?, login)
}

fn update_login_at(home: &Path, login: Option<&Login>) -> Result<Option<Login>> {
    const CHANGE: &str = "could not update ~/.config/pair/login.json";
    let Some(dir) = directory(home, &CONFIG, login.is_some())? else {
        return Ok(None);
    };
    dir.lock().map_err(|_| CHANGE)?;
    if let Some(tmp) = optional(&dir, SCRATCH, LOGIN)? {
        same(&dir, SCRATCH, &tmp).map_err(|_| CHANGE)?;
        unlink(&dir, SCRATCH).map_err(|_| CHANGE)?;
    }
    let current = optional(&dir, SIGN_IN, LOGIN)?;
    let mut removed = None;
    if let Some(login) = login {
        publish(&dir, SIGN_IN, SCRATCH, login, current.as_ref()).map_err(|_| CHANGE)?;
    } else if let Some(file) = current {
        removed = Some(parse_config(&file, LOGIN)?);
        same(&dir, SIGN_IN, &file).map_err(|_| CHANGE)?;
        unlink(&dir, SIGN_IN).map_err(|_| CHANGE)?;
    }
    dir.sync_all().map_err(|_| CHANGE)?;
    Ok(removed)
}

pub(super) struct Record {
    dir: File,
    name: CString,
    tmp: CString,
    watch: CString,
    locked: RefCell<File>,
}

const NEW: i32 = libc::O_RDWR | libc::O_CREAT | libc::O_EXCL;

fn publish(
    dir: &File,
    name: &CStr,
    tmp: &CStr,
    value: &impl Serialize,
    current: Option<&File>,
) -> Result<File> {
    let bytes = Zeroizing::new(serde_json::to_vec(value).map_err(|_| SAVE)?);
    if bytes.len() > LIMIT {
        return Err(SAVE.into());
    }
    let mut file = open_at(dir, tmp, NEW).map_err(|_| SAVE)?;
    let write = || -> Result<File> {
        // Lock the replacement before publishing it. Link records stay
        // locked even for a reader that opens the new inode.
        file.lock().map_err(|_| SAVE)?;
        if !private(&file) {
            return Err(SAVE.into());
        }
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| SAVE)?;
        if let Some(held) = current {
            same(dir, name, held)?;
        } else if optional(dir, name, SAVE)?.is_some() {
            return Err(SAVE.into());
        }
        same(dir, tmp, &file)?;
        let fd = dir.as_raw_fd();
        // SAFETY: both names are NUL-terminated and dir is live.
        if unsafe { libc::renameat(fd, tmp.as_ptr(), fd, name.as_ptr()) } != 0 {
            return Err(SAVE.into());
        }
        Ok(file)
    };
    write().inspect_err(|_| {
        let _ = unlink(dir, tmp);
    })
}

// Published records are replaced atomically. The owner view can read one
// complete version without taking either lock or cleaning up a writer's
// scratch file. Retry if the agent replaced the file as we opened it.
pub(super) fn snapshot(handle: &str) -> Result<Option<super::Session>> {
    if !valid(handle) {
        return Err("invalid local link handle".into());
    }
    let Some(dir) = links(&home()?, false)? else {
        return Ok(None);
    };
    let [name, ..] = names(handle)?;
    loop {
        let file = match open_at(&dir, &name, libc::O_RDONLY) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(STATE.into()),
        };
        let bytes = contents(&file, LIMIT, STATE);
        if file.metadata().map_err(|_| STATE)?.nlink() == 0 {
            continue;
        }
        return serde_json::from_slice(&bytes?)
            .map(Some)
            .map_err(|_| STATE.into());
    }
}

impl Record {
    pub(super) fn create(handle: &str) -> Result<Self> {
        Self::at(&home()?, handle, true)
    }

    pub(super) fn open(handle: &str) -> Result<Self> {
        Self::at(&home()?, handle, false)
    }

    fn at(home: &Path, handle: &str, create: bool) -> Result<Self> {
        if !valid(handle) {
            return Err("invalid local link handle".into());
        }
        let dir = links(home, create)?.ok_or(STATE)?;
        let [name, tmp, watch] = names(handle)?;
        loop {
            let file =
                open_at(&dir, &name, if create { NEW } else { libc::O_RDWR }).map_err(|e| {
                    if create {
                        "could not reserve a new link handle"
                    } else if e.kind() == ErrorKind::NotFound {
                        GONE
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
                watch,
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
        same(&self.dir, name, file)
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
        let file = publish(
            &self.dir,
            &self.name,
            &self.tmp,
            value,
            Some(&self.locked.borrow()),
        )?;
        *self.locked.borrow_mut() = file;
        self.dir.sync_all().map_err(|_| SAVE.into())
    }

    /// One watcher a link. It holds the returned file for as long as it runs,
    /// and the lock goes with the process. None: another watcher has it.
    pub(super) fn watcher(&self) -> Result<Option<File>> {
        let file =
            open_at(&self.dir, &self.watch, libc::O_RDWR | libc::O_CREAT).map_err(|_| STATE)?;
        if !private(&file) {
            return Err(STATE.into());
        }
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(_) => Err(STATE.into()),
        }
    }

    pub(super) fn watched(&self) -> bool {
        matches!(self.watcher(), Ok(None))
    }

    pub(super) fn remove(self) -> Result {
        self.current()?;
        // A watcher that still holds this file finds the record gone and stops.
        let _ = unlink(&self.dir, &self.watch);
        unlink(&self.dir, &self.name)
            .and_then(|_| self.dir.sync_all())
            .map_err(|_| REMOVE.into())
    }
}

/// Counts the link records nobody has touched for 7 hours, and removes them
/// when asked. A record, its scratch copy and its watcher's lock count as one. Anything that is not
/// exactly ours, or that may still be in use, is left alone and not counted.
pub(super) fn stale(remove: bool) -> Result<usize> {
    stale_at(&home()?, remove)
}

fn stale_at(home: &Path, remove: bool) -> Result<usize> {
    let Some(dir) = links(home, false)? else {
        return Ok(0);
    };
    let mut count = 0;
    for handle in handles(&dir)? {
        count += usize::from(abandoned(&dir, &handle, remove)?);
    }
    if remove && count > 0 {
        dir.sync_all().map_err(|_| REMOVE)?;
    }
    Ok(count)
}

// Only the three exact names a handle owns. A read error ends the list early,
// which can only leave more behind.
fn handles(dir: &File) -> Result<BTreeSet<String>> {
    let list = open_at(dir, c".", libc::O_RDONLY | libc::O_DIRECTORY).map_err(|_| STATE)?;
    // SAFETY: list is a live directory descriptor.
    let stream = unsafe { libc::fdopendir(list.as_raw_fd()) };
    if stream.is_null() {
        return Err(STATE.into());
    }
    std::mem::forget(list); // closedir below closes it
    let mut found = BTreeSet::new();
    loop {
        // SAFETY: stream is live, and the entry is copied before the next call.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        // SAFETY: readdir returned a valid entry with a NUL-terminated name.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let handle = name.to_str().ok().and_then(|name| {
            let scratch = || name.strip_prefix('.')?.strip_suffix(".json.tmp");
            let record = name.strip_suffix(".json").or_else(scratch);
            record.or_else(|| name.strip_suffix(".watch"))
        });
        if let Some(handle) = handle.filter(|handle| valid(handle)) {
            found.insert(handle.to_owned());
        }
    }
    // SAFETY: stream came from fdopendir and is not used again.
    unsafe { libc::closedir(stream) };
    Ok(found)
}

fn old(file: &File) -> bool {
    let age = |m: std::fs::Metadata| m.modified().ok()?.elapsed().ok();
    private(file) && file.metadata().ok().and_then(age) >= Some(ABANDONED)
}

fn abandoned(dir: &File, handle: &str, remove: bool) -> Result<bool> {
    let names = names(handle)?;
    let mut held = Vec::new();
    // The record first: a writer keeps its lock for as long as a scratch copy
    // is in use, so under that lock an old scratch copy is a dead writer's.
    // A running watcher keeps its own file locked, which keeps the handle.
    for name in &names {
        match open_at(dir, name, libc::O_RDWR) {
            Ok(file) => {
                // Age is read again under the lock, in case a writer finished
                // in between. One doubtful file keeps the whole handle.
                if !old(&file)
                    || file.try_lock().is_err()
                    || !old(&file)
                    || same(dir, name, &file).is_err()
                {
                    return Ok(false);
                }
                held.push((name, file));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return Ok(false),
        }
    }
    if remove {
        // Scratch copy first. After a crash the record is still there to be
        // found, by the next cleanup or by its own handle.
        for (name, _) in held.iter().rev() {
            unlink(dir, name).map_err(|_| REMOVE)?;
        }
    }
    Ok(!held.is_empty())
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
        time::SystemTime,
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

    const OLD_MINUTES: u64 = ABANDONED.as_secs() / 60 + 1;

    fn age(path: &Path, minutes: u64) {
        let at = SystemTime::now() - Duration::from_secs(minutes * 60);
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }

    #[test]
    fn login_replaces_a_private_file_and_leaves_the_grant_alone() {
        let home = Home::new();
        let dir = home.0.join(".config/pair");
        let path = dir.join("login.json");
        let read = || config::<Login>(&home.0, SIGN_IN, LOGIN);
        assert!(update_login_at(&home.0, None).unwrap().is_none());
        assert!(!dir.exists());
        let mut login = Login {
            origin: "https://pair.example".into(),
            token: "first".into(),
            user: "sam".into(),
        };
        update_login_at(&home.0, Some(&login)).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let old = File::open(&path).unwrap();
        let grant = dir.join("links.json");
        fs::write(&grant, GOOD).unwrap();
        mode(&grant, 0o600);
        let tmp = dir.join(".login.json.tmp");
        fs::write(&tmp, "interrupted").unwrap();
        mode(&tmp, 0o600);
        login.token = "second".into();
        update_login_at(&home.0, Some(&login)).unwrap();
        assert!(!tmp.exists());
        assert_eq!(old.metadata().unwrap().nlink(), 0);
        assert_eq!(read().unwrap().unwrap().token, "second");
        assert_eq!(update_login_at(&home.0, None).unwrap().unwrap().token, "second");
        assert!(read().unwrap().is_none());
        assert_eq!(fs::read_to_string(grant).unwrap(), GOOD);
    }

    #[test]
    fn login_refuses_linked_or_shared_files_for_reads_writes_and_removal() {
        let home = Home::new();
        let dir = home.0.join(".config/pair");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("login.json");
        let tmp = dir.join(".login.json.tmp");
        let target = dir.join("other");
        let login = Login {
            origin: "https://pair.example".into(),
            token: "synthetic".into(),
            user: "sam".into(),
        };
        let bytes = serde_json::to_vec(&login).unwrap();
        fs::write(&target, &bytes).unwrap();
        mode(&target, 0o600);
        let refuse = || {
            assert!(config::<Login>(&home.0, SIGN_IN, LOGIN).is_err());
            assert!(update_login_at(&home.0, Some(&login)).is_err());
            assert!(update_login_at(&home.0, None).is_err());
            assert_eq!(fs::read(&target).unwrap(), bytes);
        };
        symlink(&target, &path).unwrap();
        refuse();
        fs::remove_file(&path).unwrap();
        fs::hard_link(&target, &path).unwrap();
        refuse();
        fs::remove_file(&path).unwrap();
        fs::write(&path, &bytes).unwrap();
        mode(&path, 0o640);
        refuse();
        mode(&path, 0o600);
        symlink(&target, &tmp).unwrap();
        assert!(update_login_at(&home.0, Some(&login)).is_err());
        assert!(tmp.is_symlink());
        assert_eq!(fs::read(&target).unwrap(), bytes);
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
    fn one_watcher_a_link_until_it_stops_or_the_link_ends() {
        let home = Home::new();
        let r = home.record(true).unwrap();
        r.save(&"keys").unwrap();
        assert!(!r.watched());
        let first = r.watcher().unwrap().unwrap();
        assert!(r.watched() && r.watcher().unwrap().is_none());
        // Another command sees the same lock, and a running watcher keeps the handle.
        drop(r);
        let dir = home.path().parent().unwrap().to_path_buf();
        for file in dir.read_dir().unwrap() {
            age(&file.unwrap().path(), OLD_MINUTES);
        }
        assert_eq!(stale_at(&home.0, true).unwrap(), 0);
        let r = home.record(false).unwrap();
        assert!(r.watched());
        drop(first);
        assert!(!r.watched() && r.watcher().unwrap().is_some());
        // Never a lock through a link or on a file that is not privately ours.
        let lock = dir.join(format!("{HANDLE}.watch"));
        mode(&lock, 0o644);
        assert!(r.watcher().is_err() && !r.watched());
        fs::remove_file(&lock).unwrap();
        symlink(home.path(), &lock).unwrap();
        assert!(r.watcher().is_err());
        fs::remove_file(&lock).unwrap();
        let held = r.watcher().unwrap().unwrap();
        r.remove().unwrap();
        assert_eq!(dir.read_dir().unwrap().count(), 0);
        drop(held);
        // A lock left behind alone is cleaned up like a record.
        fs::write(&lock, b"").unwrap();
        mode(&lock, 0o600);
        assert_eq!(stale_at(&home.0, true).unwrap(), 0);
        age(&lock, OLD_MINUTES);
        assert_eq!(stale_at(&home.0, true).unwrap(), 1);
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

    #[test]
    fn stale_removes_only_old_unused_records_with_exact_private_names() {
        let home = Home::new();
        assert_eq!(stale_at(&home.0, true).unwrap(), 0);
        assert!(!home.0.join(".local").exists());
        let handle = |n: u8| format!("l{n:016x}");
        let reserve = |n: u8| Record::at(&home.0, &handle(n), true).unwrap();
        let dir = home.path().parent().unwrap().to_path_buf();
        let record = |n: u8| dir.join(format!("{}.json", handle(n)));
        let scratch = |n: u8| dir.join(format!(".{}.json.tmp", handle(n)));
        let write = |path: &Path, minutes: u64| {
            fs::write(path, b"synthetic").unwrap();
            mode(path, 0o600);
            age(path, minutes);
        };
        let old = |n: u8| {
            drop(reserve(n));
            age(&record(n), OLD_MINUTES);
        };
        let list = || {
            let names = dir.read_dir().unwrap().map(|entry| entry.unwrap().path());
            names.collect::<BTreeSet<_>>()
        };

        // Abandoned: a record with a killed writer's copy, a reservation that
        // was never filled, and a copy whose record is gone.
        reserve(1).save(&"keys").unwrap();
        age(&record(1), OLD_MINUTES);
        write(&scratch(1), OLD_MINUTES);
        old(2);
        write(&scratch(3), OLD_MINUTES);
        let abandoned = BTreeSet::from([record(1), scratch(1), record(2), scratch(3)]);

        // Fresh, or old with any recent activity.
        drop(reserve(4));
        age(&record(4), 6 * 60);
        old(5);
        write(&scratch(5), 1);
        write(&scratch(6), 6 * 60);
        reserve(13).save(&"live").unwrap();
        write(&scratch(13), OLD_MINUTES);
        // In use.
        let busy = reserve(7);
        age(&record(7), OLD_MINUTES);
        // Not exactly a private record of ours.
        let other = home.0.join("other");
        write(&other, OLD_MINUTES);
        old(8);
        fs::hard_link(record(8), home.0.join("second")).unwrap();
        write(&record(9), OLD_MINUTES);
        mode(&record(9), 0o644);
        symlink(&other, record(10)).unwrap();
        old(11);
        symlink(&other, scratch(11)).unwrap();
        fs::create_dir(record(12)).unwrap();
        // Not a record name at all.
        for name in [
            "notes.json",
            "l0123.json",
            "l00000000000000AB.json",
            "l000000000000000d.json.bak",
            "l000000000000000e.json.tmp",
            ".l000000000000000f.json",
        ] {
            write(&dir.join(name), OLD_MINUTES);
        }

        let before = list();
        assert_eq!(stale_at(&home.0, false).unwrap(), 3);
        assert_eq!(list(), before);
        assert_eq!(stale_at(&home.0, true).unwrap(), 3);
        assert_eq!(list(), &before - &abandoned);
        assert_eq!(stale_at(&home.0, true).unwrap(), 0);
        assert_eq!(fs::read(&other).unwrap(), b"synthetic");

        drop(busy);
        assert_eq!(stale_at(&home.0, true).unwrap(), 1);
        assert!(!record(7).exists());
        assert_eq!(list().len(), before.len() - 5);
    }

    #[test]
    fn directory_errors_name_the_component_without_the_absolute_home() {
        let home = Home::new();
        drop(home.record(true).unwrap());
        let state = home.0.join(".local/state");
        let check = |at: &str| {
            let expected = format!("{DIRECTORY}. Check {at}");
            assert_eq!(home.record(false).err().unwrap(), expected);
            assert_eq!(stale_at(&home.0, true).unwrap_err(), expected);
        };
        mode(&state, 0o775);
        check("~/.local/state");
        mode(&state, 0o700);
        fs::rename(state.join("pair"), state.join("moved")).unwrap();
        symlink("moved", state.join("pair")).unwrap();
        check("~/.local/state/pair");
        mode(&home.0, 0o777);
        check("~");
        mode(&home.0, 0o700);
        assert!(home.path().exists() || state.join("moved/links").exists());
    }
}
