//! Conversation sessions, one JSON file each in `.repoquiver/sessions`.
//!
//! Other processes (a second server, or the sync hook) share the directory, so
//! reads reload from disk and writes hold a cross-process lock.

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
    go_json, go_time, io_message, now, null_default, path_error, random_u64, write_atomic,
    zero_time,
};
use crate::logger::{self, Level};
use crate::util;

/// Caps one stored message so a runaway client cannot fill the disk or the next
/// response.
pub const MAX_MESSAGE_BYTES: usize = 256 << 10;
/// Caps how much of one session file is read.
const MAX_SESSION_BYTES: u64 = 64 << 20;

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

type Cache = BTreeMap<String, Session>;

/// Caches the sessions stored on disk.
pub struct SessionManager {
    sessions: Mutex<Cache>,
    storage: PathBuf,
}

impl SessionManager {
    pub fn new(project: impl AsRef<Path>) -> Result<Self> {
        let storage = datadir::ensure(project.as_ref(), &["sessions"])
            .map_err(|error| anyhow!("failed to create sessions dir: {error}"))?;
        let manager = Self {
            sessions: Mutex::new(Cache::new()),
            storage,
        };
        manager.load_sessions(&mut manager.cache(), Level::Warn);
        Ok(manager)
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
        self.save_session(&session)
            .map_err(|error| anyhow!("failed to persist new session: {error}"))?;
        cache.insert(id, session.clone());
        Ok(session)
    }

    pub fn get_session(&self, id: &str) -> Option<Session> {
        self.refresh(&mut self.cache(), id)
    }

    /// Appends a "user" or "assistant" message.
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
        let mut session = match self.read_session(session_id) {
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
        cache.insert(session_id.to_string(), session);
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
        self.load_sessions(&mut cache, Level::Debug);
        sorted(cache.values().cloned().collect())
    }

    pub fn list_sessions_by_project(&self, project_id: &str) -> Vec<Session> {
        let mut sessions = self.list_sessions();
        sessions.retain(|session| session.project_id == project_id);
        sessions
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        let mut cache = self.cache();
        if !valid_session_id(id) {
            bail!("session not found: {id}");
        }
        let _lock = self.lock()?;
        let path = self.file_path(id);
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

    fn lock(&self) -> Result<datadir::LockGuard> {
        datadir::lock(&self.storage.join(".lock"))
    }

    fn file_path(&self, id: &str) -> PathBuf {
        self.storage.join(format!("{id}.json"))
    }

    fn save_session(&self, session: &Session) -> Result<()> {
        if !valid_session_id(&session.id) {
            bail!("invalid session id");
        }
        let data = go_json(session)?;
        write_atomic(&self.file_path(&session.id), ".session-", data.as_bytes())
    }

    /// Loads one session from disk. It does not need the file lock because
    /// saves replace files atomically.
    fn read_session(&self, id: &str) -> Result<Session, ReadError> {
        if !valid_session_id(id) {
            return Err(ReadError::Missing);
        }
        let path = self.file_path(id);
        // Session files live in the project, where a repository can ship them.
        let data = util::read_within(&self.storage, &path, MAX_SESSION_BYTES);
        let data = data.map_err(|error| match error.kind() {
            ErrorKind::NotFound => ReadError::Missing,
            _ => ReadError::Failed(path_error("open", &path, &error)),
        })?;
        let session: Session = serde_json::from_slice(&data)
            .map_err(|error| ReadError::Failed(anyhow!("failed to decode: {error}")))?;
        if session.id != id {
            return Err(ReadError::Failed(anyhow!(
                "file holds a different session id"
            )));
        }
        Ok(session)
    }

    /// Brings one cached session up to date. On a read error other than a
    /// missing file the cached copy is kept.
    fn refresh(&self, cache: &mut Cache, id: &str) -> Option<Session> {
        match self.read_session(id) {
            Ok(session) => {
                cache.insert(id.to_string(), session);
            }
            Err(ReadError::Missing) => {
                cache.remove(id);
            }
            Err(ReadError::Failed(_)) => {}
        }
        cache.get(id).cloned()
    }

    /// Replaces the cache with what is on disk.
    fn load_sessions(&self, cache: &mut Cache, report: Level) {
        let entries = match fs::read_dir(&self.storage) {
            Ok(entries) => entries,
            Err(error) => {
                crate::log_debug!("cannot list sessions: {}", io_message(&error));
                return;
            }
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();

        let mut loaded = Cache::new();
        for name in names {
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            match self.read_session(id) {
                Ok(session) => {
                    loaded.insert(id.to_string(), session);
                }
                Err(ReadError::Missing) => logger::log(
                    report,
                    format_args!("ignoring session file {name}: file does not exist"),
                ),
                Err(ReadError::Failed(error)) => {
                    logger::log(
                        report,
                        format_args!("ignoring session file {name}: {error}"),
                    );
                    if let Some(cached) = cache.remove(id) {
                        loaded.insert(id.to_string(), cached);
                    }
                }
            }
        }
        *cache = loaded;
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
