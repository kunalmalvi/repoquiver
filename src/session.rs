//! Conversation sessions, one JSON file each in `.repoquiver/sessions`.
//!
//! Other processes (a second server, or the sync hook) share the directory, so
//! reads reload from disk and writes hold a cross-process lock.
//!
//! When the directory cannot be written to, sessions are kept in memory and
//! [`SessionManager::persist_reason`] says why.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::datadir;
use crate::datadir::files::{
    create_private, go_json, go_time, io_message, now, null_default, path_error, random_u64,
    write_atomic, zero_time,
};
use crate::logger::{self, Level};
use crate::util;

/// Caps one stored message so a runaway client cannot fill the disk or the next
/// response.
pub const MAX_MESSAGE_BYTES: usize = 256 << 10;
/// Caps one stored session. A message that would take it past this is refused.
const MAX_SESSION_BYTES: u64 = 64 << 20;
/// How much more than that is still read. Earlier releases saved one message
/// past the limit and then could not read the file; JSON writes each of its
/// bytes as six at most.
const READ_SLACK_BYTES: u64 = 6 * MAX_MESSAGE_BYTES as u64 + 4096;
/// The names of files being saved, between these two.
const TEMP_PREFIX: &str = ".session-";
const TEMP_SUFFIX: &str = ".tmp";
const LOCK_FILE: &str = ".lock";

/// A session that cannot take another message.
#[derive(Debug)]
pub struct SessionFull {
    id: String,
    bytes: u64,
    limit: u64,
}

impl std::fmt::Display for SessionFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { id, bytes, limit } = self;
        write!(
            f,
            "session {id} is full: it would be {bytes} bytes and the limit is {limit}. \
             Its history is kept; start a new session with create_session"
        )
    }
}

impl std::error::Error for SessionFull {}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Message {
    #[serde(deserialize_with = "null_default")]
    pub role: String,
    #[serde(deserialize_with = "null_default")]
    pub content: String,
    #[serde(with = "go_time")]
    pub time: DateTime<FixedOffset>,
}

impl Default for Message {
    fn default() -> Self {
        Self {
            role: String::new(),
            content: String::new(),
            time: zero_time(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Session {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub project_id: String,
    #[serde(deserialize_with = "null_default")]
    pub messages: Vec<Message>,
    #[serde(with = "go_time")]
    pub created_at: DateTime<FixedOffset>,
    #[serde(with = "go_time")]
    pub updated_at: DateTime<FixedOffset>,
    #[serde(deserialize_with = "null_default")]
    pub metadata: BTreeMap<String, Value>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            messages: Vec::new(),
            created_at: zero_time(),
            updated_at: zero_time(),
            metadata: BTreeMap::new(),
        }
    }
}

enum ReadError {
    Missing,
    Failed(anyhow::Error),
}

type Cache = BTreeMap<String, (Option<util::Stamp>, Session)>;

/// Where sessions are kept.
enum Store {
    /// One file each in this directory.
    Disk(PathBuf),
    /// Nothing can be stored, for this reason: the cache is all there is.
    Memory(String),
}

/// Caches the sessions stored on disk.
pub struct SessionManager {
    sessions: Mutex<Cache>,
    store: Store,
    /// [`MAX_SESSION_BYTES`], except in tests.
    limit: u64,
}

impl SessionManager {
    /// Fails when the sessions directory cannot be created or must not be used.
    pub fn new(project: impl AsRef<Path>) -> Result<Self> {
        let dir = Self::directory(project.as_ref())?;
        remove_abandoned_files(&dir);
        let manager = Self::with(Store::Disk(dir.clone()));
        manager.load_sessions(&dir, &mut manager.cache(), Level::Warn);
        Ok(manager)
    }

    /// As [`SessionManager::new`], keeping sessions in memory when they cannot
    /// be stored. Those already stored are still shown if they can be read.
    pub fn open(project: impl AsRef<Path>) -> Self {
        let dir = match Self::directory(project.as_ref()) {
            Ok(dir) => dir,
            Err(error) => return Self::with(Store::Memory(error.to_string())),
        };
        if let Err(error) = writable(&dir) {
            let reason = format!("cannot write to {}: {error}", dir.display());
            let manager = Self::with(Store::Memory(reason));
            manager.load_sessions(&dir, &mut manager.cache(), Level::Warn);
            return manager;
        }
        remove_abandoned_files(&dir);
        let manager = Self::with(Store::Disk(dir.clone()));
        manager.load_sessions(&dir, &mut manager.cache(), Level::Warn);
        manager
    }

    fn directory(project: &Path) -> Result<PathBuf> {
        datadir::ensure(project, &["sessions"])
            .map_err(|error| anyhow!("failed to create sessions dir: {error}"))
    }

    fn with(store: Store) -> Self {
        Self {
            sessions: Mutex::new(Cache::new()),
            store,
            limit: MAX_SESSION_BYTES,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_limit(&mut self, limit: u64) {
        self.limit = limit;
    }

    /// Why sessions are lost when this process ends, if they are.
    pub fn persist_reason(&self) -> Option<&str> {
        match &self.store {
            Store::Disk(_) => None,
            Store::Memory(reason) => Some(reason),
        }
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Creates and stores a session. A blank project id becomes "default".
    pub fn create_session(&self, project_id: &str) -> Result<Session> {
        let project_id = match project_id.trim() {
            "" => "default",
            trimmed => trimmed,
        };
        let mut cache = self.cache();
        let id = (0..10)
            .map(|_| generate_id())
            .find(|id| !cache.contains_key(id))
            .ok_or_else(|| anyhow!("failed to allocate a unique session id"))?;
        let created = now();
        let session = Session {
            id: id.clone(),
            project_id: project_id.to_string(),
            created_at: created,
            updated_at: created,
            ..Session::default()
        };
        self.lock()
            .and_then(|_lock| self.save_session(&session))
            .map_err(|error| anyhow!("failed to persist new session: {error}"))?;
        let stamp = match &self.store {
            Store::Disk(dir) => util::Stamp::of(&file_path(dir, &id)),
            Store::Memory(_) => None,
        };
        cache.insert(id, (stamp, session.clone()));
        Ok(session)
    }

    pub fn get_session(&self, id: &str) -> Option<Session> {
        self.refresh(&mut self.cache(), id)
    }

    /// Appends a "user" or "assistant" message. Fails with [`SessionFull`] when
    /// the session has no room for it.
    pub fn add_message(&self, session_id: &str, role: &str, content: &str) -> Result<()> {
        if role != "user" && role != "assistant" {
            bail!("role must be 'user' or 'assistant'");
        }
        if content.len() > MAX_MESSAGE_BYTES {
            bail!(
                "message is {} bytes; the limit is {MAX_MESSAGE_BYTES}",
                content.len()
            );
        }
        let mut cache = self.cache();
        let _lock = self.lock()?;

        // Append to what is on disk now, not to the cached copy: another
        // process may have added messages since it was loaded.
        let current = match &self.store {
            Store::Disk(dir) => self.read_session(dir, session_id),
            Store::Memory(_) => cache
                .get(session_id)
                .map(|(_, s)| s.clone())
                .ok_or(ReadError::Missing),
        };
        let mut session = match current {
            Ok(session) => session,
            Err(ReadError::Missing) => {
                cache.remove(session_id);
                bail!("session not found: {session_id}");
            }
            Err(ReadError::Failed(error)) => {
                bail!("failed to read session {session_id}: {error}")
            }
        };
        let time = now();
        session.messages.push(Message {
            role: role.to_string(),
            content: content.to_string(),
            time,
        });
        session.updated_at = now();
        self.save_session(&session)?;
        let stamp = match &self.store {
            Store::Disk(dir) => util::Stamp::of(&file_path(dir, session_id)),
            Store::Memory(_) => None,
        };
        cache.insert(session_id.to_string(), (stamp, session));
        Ok(())
    }

    /// The messages of a session, empty when there is no such session.
    pub fn get_messages(&self, session_id: &str) -> Vec<Message> {
        self.get_session(session_id)
            .map(|session| session.messages)
            .unwrap_or_default()
    }

    /// All sessions, most recently updated first.
    pub fn list_sessions(&self) -> Vec<Session> {
        let mut cache = self.cache();
        if let Store::Disk(dir) = &self.store {
            self.load_sessions(dir, &mut cache, Level::Debug);
        }
        sorted(cache.values().map(|(_, s)| s.clone()).collect())
    }

    pub fn list_sessions_by_project(&self, project_id: &str) -> Vec<Session> {
        let mut sessions = self.list_sessions();
        sessions.retain(|session| session.project_id == project_id);
        sessions
    }

    /// Why a session that is stored cannot be shown, if that is the case.
    pub fn load_error(&self, id: &str) -> Option<String> {
        let Store::Disk(dir) = &self.store else {
            return None;
        };
        match self.read_session(dir, id) {
            Err(ReadError::Failed(error)) => Some(error.to_string()),
            _ => None,
        }
    }

    /// The stored sessions missing from [`SessionManager::list_sessions`]
    /// because they cannot be read, with the reason for each.
    pub fn unreadable_sessions(&self) -> Vec<String> {
        let Store::Disk(dir) = &self.store else {
            return Vec::new();
        };
        let cache = self.cache();
        session_ids(dir)
            .iter()
            .filter(|id| !cache.contains_key(*id))
            .filter_map(|id| match self.read_session(dir, id) {
                Err(ReadError::Failed(error)) => Some(error.to_string()),
                _ => None,
            })
            .collect()
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        let mut cache = self.cache();
        if !valid_session_id(id) {
            bail!("session not found: {id}");
        }
        let Store::Disk(dir) = &self.store else {
            return match cache.remove(id) {
                Some(_) => Ok(()),
                None => bail!("session not found: {id}"),
            };
        };
        let _lock = self.lock()?;
        let path = file_path(dir, id);
        match fs::remove_file(&path) {
            Ok(()) => {
                cache.remove(id);
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                cache.remove(id);
                bail!("session not found: {id}")
            }
            Err(error) => {
                bail!(
                    "failed to delete session file: {}",
                    path_error("remove", &path, &error)
                )
            }
        }
    }

    /// Held by everyone who writes to the directory. There is nothing to lock
    /// in memory.
    fn lock(&self) -> Result<Option<datadir::LockGuard>> {
        match &self.store {
            Store::Disk(dir) => datadir::lock(&dir.join(LOCK_FILE)).map(Some),
            Store::Memory(_) => Ok(None),
        }
    }

    fn save_session(&self, session: &Session) -> Result<()> {
        if !valid_session_id(&session.id) {
            bail!("invalid session id");
        }
        let data = go_json(session)?;
        // What could not be read again must not be written.
        let bytes = data.len() as u64;
        if bytes > self.limit {
            return Err(SessionFull {
                id: session.id.clone(),
                bytes,
                limit: self.limit,
            }
            .into());
        }
        match &self.store {
            Store::Disk(dir) => {
                write_atomic(&file_path(dir, &session.id), TEMP_PREFIX, data.as_bytes())
            }
            Store::Memory(_) => Ok(()),
        }
    }

    /// Loads one session from disk. It does not need the file lock because
    /// saves replace files atomically.
    fn read_session(&self, dir: &Path, id: &str) -> Result<Session, ReadError> {
        if !valid_session_id(id) {
            return Err(ReadError::Missing);
        }
        let path = file_path(dir, id);
        // Session files live in the project, where a repository can ship them.
        let limit = self.limit.saturating_add(READ_SLACK_BYTES);
        let data = util::read_within(dir, &path, limit);
        let data = data.map_err(|error| match error.kind() {
            ErrorKind::NotFound => ReadError::Missing,
            _ => ReadError::Failed(path_error("open", &path, &error)),
        })?;
        let session: Session = serde_json::from_slice(&data).map_err(|error| {
            ReadError::Failed(anyhow!("failed to decode: {error} in {}", path.display()))
        })?;
        if session.id != id {
            return Err(ReadError::Failed(anyhow!(
                "file holds a different session id: {}",
                path.display()
            )));
        }
        Ok(session)
    }

    /// Brings one cached session up to date. On a read error other than a
    /// missing file the cached copy is kept.
    fn refresh(&self, cache: &mut Cache, id: &str) -> Option<Session> {
        if let Store::Disk(dir) = &self.store {
            let path = file_path(dir, id);
            let stamp = util::Stamp::of(&path);
            let unchanged = stamp.is_some()
                && !path_just_written(&path)
                && cache.get(id).is_some_and(|(old, _)| *old == stamp);
            if !unchanged {
                match self.read_session(dir, id) {
                    Ok(session) => {
                        cache.insert(id.to_string(), (stamp, session));
                    }
                    Err(ReadError::Missing) => {
                        cache.remove(id);
                    }
                    Err(ReadError::Failed(_)) => {}
                }
            }
        }
        cache.get(id).map(|(_, s)| s.clone())
    }

    /// Replaces the cache with what is on disk, reusing parsed sessions whose
    /// file stamp has not changed.
    fn load_sessions(&self, dir: &Path, cache: &mut Cache, report: Level) {
        let mut loaded = Cache::new();
        for id in session_ids(dir) {
            let path = file_path(dir, &id);
            let stamp = util::Stamp::of(&path);
            if stamp.is_some() && !path_just_written(&path) {
                if let Some((old, session)) = cache.get(&id) {
                    if *old == stamp {
                        loaded.insert(id, (stamp, session.clone()));
                        continue;
                    }
                }
            }
            match self.read_session(dir, &id) {
                Ok(session) => {
                    loaded.insert(id, (stamp, session));
                }
                Err(ReadError::Missing) => logger::log(
                    report,
                    format_args!("ignoring session file {id}.json: file does not exist"),
                ),
                Err(ReadError::Failed(error)) => {
                    logger::log(
                        report,
                        format_args!("ignoring session file {id}.json: {error}"),
                    );
                    if let Some(cached) = cache.remove(&id) {
                        loaded.insert(id, cached);
                    }
                }
            }
        }
        *cache = loaded;
    }
}

fn path_just_written(path: &Path) -> bool {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .is_some_and(util::just_written)
}

fn file_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// The ids the files in `dir` are named after, in order.
fn session_ids(dir: &Path) -> Vec<String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            crate::log_debug!("cannot list sessions: {}", io_message(&error));
            return Vec::new();
        }
    };
    let mut ids: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
        .collect();
    ids.sort();
    ids
}

/// Whether files can be saved in `dir`, which a read-only checkout or mount
/// does not allow.
fn writable(dir: &Path) -> Result<()> {
    let lock = dir.join(LOCK_FILE);
    datadir::open_lock_file(&lock).map_err(|error| path_error("open", &lock, &error))?;
    let probe = dir.join(format!("{TEMP_PREFIX}{}{TEMP_SUFFIX}", random_u64()));
    create_private(&probe).map_err(|error| path_error("open", &probe, &error))?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Removes what processes that were killed while saving left behind. Every
/// writer holds the lock, so while we do, none of these is being written.
fn remove_abandoned_files(dir: &Path) {
    // Someone is writing: the next start will do it.
    let Ok(_lock) = datadir::try_lock(&dir.join(LOCK_FILE)) else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(TEMP_PREFIX)
            && name.ends_with(TEMP_SUFFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// `<unix seconds>-<24 hex digits>`.
fn generate_id() -> String {
    let mut hash = Sha256::new();
    for _ in 0..2 {
        hash.update(random_u64().to_le_bytes());
    }
    let random: String = hash
        .finalize()
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{}-{random}", Utc::now().timestamp())
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn sorted(mut sessions: Vec<Session>) -> Vec<Session> {
    sessions.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    sessions
}

#[cfg(test)]
mod tests;
