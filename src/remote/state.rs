//! All local mutations, including CLI submissions and bridge receipts, go
//! through the same snapshot lock. Never hold it while doing socket I/O.
use super::protocol::{Conversation, Handoff, Role};
use crate::{
    Result,
    agents::{self, Me, Wake},
    store::{self, at},
};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Write};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_of: Option<String>,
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
    fn prepared(me: &Me, folder: PathBuf) -> Result<Self> {
        let (push, home) = push_config(&me.agent)?;
        Ok(Self {
            version: 1,
            agent: me.agent.id.clone(),
            session: me.session.clone(),
            folder,
            push,
            home,
            role: None,
            repeat_of: None,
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
        })
    }

    pub fn matches(&self, me: &Me) -> bool {
        !me.named && self.agent == me.agent.id && self.session == me.session
    }

    pub(super) fn same_target(&self, other: &Self) -> bool {
        self.agent == other.agent
            && self.session == other.session
            && self.folder == other.folder
            && self.push == other.push
            && self.home == other.home
    }

    pub(super) fn can_rejoin(&self) -> bool {
        self.push.as_ref().is_some_and(|args| {
            ["{session}", "{message}"]
                .iter()
                .all(|field| args.iter().skip(1).any(|arg| arg.contains(field)))
        })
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

    pub fn create(me: &Me, repeat_of: Option<&str>) -> Result<Self> {
        let folder = std::env::current_dir().map_err(|e| e.to_string())?;
        let mut st = State::prepared(me, folder)?;
        let previous = repeat_of.map(Channel::open).transpose()?;
        if let Some(prior) = &previous {
            let old = prior.read()?;
            if !old.same_target(&st) {
                return Err(
                    "repeat requires the original session, folder and agent configuration".into(),
                );
            }
            if old.ended.as_deref() != Some("finished")
                || prior.exclusive("repeat")?.is_some()
                || prior.dir.join("next").exists()
            {
                return Err("no owner waiting for this handle. Check the --repeat terminal".into());
            }
        }
        st.repeat_of = repeat_of.map(str::to_owned);
        let channel = Self::allocate(&st)?;
        // Write the pointer first, under the registry lock. A killed writer
        // cannot leave a live reservation that the waiter can never find.
        if let Some(prior) = previous {
            let path = prior.dir.join("next");
            let mut f = at(
                &path,
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path),
            )?;
            at(&path, f.write_all(channel.id.as_bytes()))?;
        }
        channel.save(&st)?;
        Ok(channel)
    }

    /// Read only this waiter's successor, without scanning old transcripts.
    pub(super) fn successor(&self) -> Result<Option<(Channel, State)>> {
        let path = self.dir.join("next");
        if !at(&path, path.try_exists())? {
            return Ok(None);
        }
        let _registry = store::registry_lock()?;
        let f = at(
            &path,
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path),
        )?;
        let mut id = String::new();
        at(&path, f.take(8).read_to_string(&mut id))?;
        let ch = Channel::open(&id)?;
        let st = ch.read()?;
        if st.repeat_of.as_deref() != Some(&self.id) || st.role.is_some() || st.ended.is_some() {
            return Err("repeat preparation changed, cancelled or expired".into());
        }
        Ok(Some((ch, st)))
    }

    fn allocate(state: &State) -> Result<Self> {
        let parent = root()?;
        match DirBuilder::new().mode(0o700).create(&parent) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            r => at(&parent, r)?,
        }
        let id = format!("r{}", store::new_id()?);
        let dir = parent.join(&id);
        at(&dir, DirBuilder::new().mode(0o700).create(&dir))?;
        // Publish the immutable owner before state.json. If that snapshot
        // later becomes unreadable, other sessions can still pair locally.
        let path = dir.join("reservation");
        let mut file = at(
            &path,
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path),
        )?;
        let owner = (&id, &state.agent, &state.session);
        serde_json::to_writer(&mut file, &owner).map_err(|e| e.to_string())?;
        at(&path, file.sync_all())?;
        Ok(Self { id, dir })
    }

    /// Only a valid record for this handle can disambiguate a damaged
    /// snapshot. Older previews have none. Never use this to grant access.
    fn reserved_for_another(&self, me: &Me) -> bool {
        let Ok(file) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.dir.join("reservation"))
        else {
            return false;
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 65536)
        {
            return false;
        }
        let Ok((id, agent, session)) = serde_json::from_reader::<_, (String, String, String)>(file)
        else {
            return false;
        };
        id == self.id
            && !agent.is_empty()
            && !session.is_empty()
            && (agent != me.agent.id || session != me.session)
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
            } else if state.role.is_none()
                && let Some(prior) = &state.repeat_of
                && !Channel::open(prior)
                    .and_then(|ch| ch.exclusive("repeat"))
                    .is_ok_and(|lock| lock.is_none())
            {
                state.close("repeat owner stopped");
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
        let ch = Channel::open(&id)?;
        let s = match ch.read() {
            Ok(s) => s,
            Err(_) if ch.reserved_for_another(me) => continue,
            Err(e) => return Err(e),
        };
        if s.matches(me) && s.ended.is_none() {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Reserve the original push session again, never the owner's current folder
/// or terminal. Publish the claimed snapshot only after taking its bridge lock.
pub(super) fn repeat_join(previous: &State, until: u64) -> Result<(Channel, State, File)> {
    let _registry = store::registry_lock()?;
    let me = Me {
        agent: agents::named(&previous.agent)?,
        session: previous.session.clone(),
        terminal: None,
        named: false,
    };
    if let Some(p) = crate::active(&me)? {
        return Err(format!("already in pair {}", p.id));
    }
    if !previous.folder.is_dir()
        || !previous
            .folder
            .canonicalize()
            .is_ok_and(|dir| dir == previous.folder)
    {
        return Err("prepared folder is no longer available".into());
    }
    let mut st = State::prepared(&me, previous.folder.clone())?;
    if now() >= until || !st.can_rejoin() {
        return Err("repeat expired or queue unavailable. Prepare a new pair".into());
    }
    if !st.same_target(previous) {
        return Err("push program or agent home differs from the prepared session".into());
    }
    st.role = Some(Role::Joiner);
    let ch = Channel::allocate(&st)?;
    let bridge = ch.exclusive("bridge")?.ok_or("bridge already running")?;
    ch.save(&st)?;
    Ok((ch, st, bridge))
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
