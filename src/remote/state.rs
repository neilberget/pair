//! All local mutations, including CLI submissions and bridge receipts, go
//! through the same snapshot lock. Never hold it while doing socket I/O.
use super::protocol::{Conversation, Handoff, Role};
use crate::{
    Result,
    agents::{Me, Wake},
    store::{self, at},
};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const PREPARE: u64 = 600;
pub const ACTIVE: u64 = 1800;
pub const RECOVER: u64 = 300;
pub const FINISH: u64 = 10;

pub fn now() -> u64 {
    store::now() as u64
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    version: u8,
    pub agent: String,
    pub session: String,
    pub folder: PathBuf,
    pub push: Option<Vec<String>>,
    pub home: Option<(String, String)>,
    pub role: Option<Role>,
    pub created: u64,
    pub started: Option<u64>,
    pub lost: Option<u64>,
    pub finishing: Option<u64>,
    pub ended: Option<String>,
    pub ended_here: bool,
    pub chat: Conversation,
    pub notices: Vec<String>,
    pub retry_notice: bool,
    pub wake_error: bool,
}

impl State {
    pub fn matches(&self, me: &Me) -> bool {
        !me.named && self.agent == me.agent.id && self.session == me.session
    }

    pub fn phase(&self) -> &'static str {
        if self.ended.is_some() {
            "ended"
        } else if self.chat.finishing {
            "finishing"
        } else if self.lost.is_some() {
            "reconnecting"
        } else if self.started.is_some() {
            "active"
        } else if self.role.is_some() {
            "connecting"
        } else {
            "prepared"
        }
    }

    pub fn expiry(&self, at: u64) -> Option<&'static str> {
        if self.finishing.is_some_and(|t| at >= t + FINISH) {
            return Some("finish timed out");
        }
        if self.lost.is_some_and(|t| at >= t + RECOVER) {
            return Some("connection lost");
        }
        if let Some(t) = self.started {
            if at >= t + ACTIVE {
                return Some("expired");
            }
        } else if at >= self.created + PREPARE {
            return Some("preparation expired");
        }
        None
    }

    pub fn finish(&mut self) {
        self.chat.finishing = true;
        self.finishing.get_or_insert_with(now);
    }

    pub fn close(&mut self, reason: &str) {
        if self.ended.is_none() {
            self.ended = Some(reason.into());
            self.notices.clear();
            self.retry_notice = false;
        }
    }

    pub fn next_incoming(&self) -> Option<usize> {
        self.chat
            .log
            .iter()
            .position(|e| Some(e.message.author) != self.role && e.handoff == Handoff::Waiting)
    }

    pub fn notice(&mut self, text: String) {
        if !self.notices.contains(&text) && self.notices.len() < 100 {
            self.notices.push(text);
        }
    }
}

#[derive(Clone)]
pub struct Channel {
    pub id: String,
    pub dir: PathBuf,
}

pub fn is_id(id: &str) -> bool {
    id.len() == 7 && id.starts_with('r') && id[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

fn root() -> Result<PathBuf> {
    Ok(store::root()?.join("remote"))
}

fn guard(dir: &Path, name: &str) -> Result<File> {
    let p = dir.join(name);
    at(
        &p,
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .write(true)
            .open(&p),
    )
}

impl Channel {
    pub fn open(id: &str) -> Result<Self> {
        if !is_id(id) {
            return Err("bad remote handle".into());
        }
        let dir = root()?.join(id);
        if !dir.join("state.json").is_file() {
            return Err(format!("no remote pair {id}"));
        }
        Ok(Self { id: id.into(), dir })
    }

    pub fn create(me: &Me) -> Result<Self> {
        let parent = root()?;
        match DirBuilder::new().mode(0o700).create(&parent) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            r => at(&parent, r)?,
        }
        let id = format!("r{}", store::new_id()?);
        let dir = parent.join(&id);
        let (push, home) = push_config(&me.agent)?;
        let st = State {
            version: 1,
            agent: me.agent.id.clone(),
            session: me.session.clone(),
            folder: std::env::current_dir().map_err(|e| e.to_string())?,
            push,
            home,
            role: None,
            created: now(),
            started: None,
            lost: None,
            finishing: None,
            ended: None,
            ended_here: false,
            chat: Conversation::default(),
            notices: Vec::new(),
            retry_notice: false,
            wake_error: false,
        };
        at(&dir, DirBuilder::new().mode(0o700).create(&dir))?;
        let channel = Self { id, dir };
        channel.save(&st)?;
        Ok(channel)
    }

    fn save(&self, state: &State) -> Result {
        let tmp = self.dir.join("state.tmp");
        let data = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        let mut f = at(
            &tmp,
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&tmp),
        )?;
        at(&tmp, f.write_all(&data).and_then(|_| f.sync_all()))?;
        at(&tmp, fs::rename(&tmp, self.dir.join("state.json")))?;
        at(
            &self.dir,
            File::open(&self.dir).and_then(|dir| dir.sync_all()),
        )
    }

    /// The lock file stays put even when a snapshot is replaced.
    pub fn exclusive(&self, name: &str) -> Result<Option<File>> {
        let f = guard(&self.dir, name)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e.to_string()),
        }
    }

    fn load(&self) -> Result<(File, State, Vec<u8>)> {
        let lock = guard(&self.dir, "lock")?;
        at(&self.dir, lock.lock())?;
        let path = self.dir.join("state.json");
        let data = at(&path, fs::read(&path))?;
        let mut state: State = store::parse(&path, &data)?;
        if state.version != 1
            || state.chat.peer_stored > state.chat.log.len()
            || state.chat.log.len() > state.chat.limit()
        {
            return Err("invalid or unsupported remote state".into());
        }
        if state.ended.is_none() {
            if let Some(reason) = state.expiry(now()) {
                state.close(reason);
            } else if state.role.is_some() && self.exclusive("bridge")?.is_some() {
                state.close("bridge stopped");
            }
            if state.ended.is_some() {
                self.save(&state)?;
            }
        }
        Ok((lock, state, data))
    }

    pub fn read(&self) -> Result<State> {
        self.load().map(|(_, s, _)| s)
    }

    pub fn update<T>(&self, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let (_lock, mut state, data) = self.load()?;
        let result = change(&mut state)?;
        if serde_json::to_vec(&state).map_err(|e| e.to_string())? != data {
            self.save(&state)?;
        }
        Ok(result)
    }
}

/// Snapshot names only. Read each under its own lock and drop old logs
/// before moving to the next one. A new state appears in one rename.
pub(super) fn ids() -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let parent = root()?;
    let dirs = match fs::read_dir(&parent) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(ids),
        r => at(&parent, r)?,
    };
    for dir in dirs {
        let dir = at(&parent, dir)?;
        let id = dir.file_name().to_string_lossy().into_owned();
        if !is_id(&id) || !dir.path().join("state.json").is_file() {
            continue;
        }
        ids.push(id);
    }
    Ok(ids)
}

/// Called under the same registry lock as local start / join. Old binaries
/// don't see remote folders. Never create a joinable local meta.json here.
pub fn reserved(me: &Me) -> Result<Option<String>> {
    for id in ids()? {
        let s = Channel::open(&id)?.read()?;
        if s.matches(me) && s.ended.is_none() {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

type PushConfig = (Option<Vec<String>>, Option<(String, String)>);

/// Pin the configured command and home. Never execute a path from a peer or
/// the snapshot itself. Resolve again in the owner's shell and compare.
pub fn push_config(agent: &crate::agents::Agent) -> Result<PushConfig> {
    if agent.wake != Wake::Push {
        return Ok((None, None));
    }
    let mut template = agent.push("{session}", "{message}");
    let program = &template[0];
    if program.contains('{') {
        return Err("push program must be fixed".into());
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let resolved = std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(program))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("cannot find push program {program}"))?;
    template[0] = at(&resolved, resolved.canonicalize())?
        .to_string_lossy()
        .into_owned();
    let home = agent
        .setup
        .as_ref()
        .and_then(|a| a.home_env.as_ref())
        .and_then(|var| crate::env(var).map(|v| (var.clone(), v)));
    Ok((Some(template), home))
}
