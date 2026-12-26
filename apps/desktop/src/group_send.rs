//! Prepared group-send journal: one unresolved idempotent `groups.send` intent per room.
//! Kept outside preferences/backups, written atomically with compare-and-set semantics.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::state::GroupRoomBinding;

pub const GROUP_SEND_JOURNAL_UNREADABLE: &str = "Saved group message is unreadable.";
pub const GROUP_SEND_JOURNAL_READ_ERROR: &str = "Could not read the saved group message.";
pub const GROUP_SEND_JOURNAL_WRITE_ERROR: &str = "Could not save the group message.";
pub const GROUP_SEND_ROUTE_REQUIRED: &str = "A room route is required to save a message.";
pub const GROUP_SEND_JOURNAL_VERSION: &str = "canonical-group-send-v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSendJournalError(pub &'static str);

impl std::fmt::Display for GroupSendJournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for GroupSendJournalError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSendBinding {
    #[serde(alias = "connectionId")]
    pub connection_id: String,
    #[serde(default)]
    pub profile: String,
    #[serde(alias = "roomId")]
    pub room_id: String,
}

impl From<&GroupRoomBinding> for GroupSendBinding {
    fn from(binding: &GroupRoomBinding) -> Self {
        Self {
            connection_id: binding.connection_id.clone(),
            profile: binding.profile.clone(),
            room_id: binding.room_id.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupSendParams {
    pub room_id: String,
    pub event_id: String,
    pub payload: Value,
}

/// One durable `groups.send` intent. `attempts` counts requests that may have posted it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupSendIntent {
    pub binding: GroupSendBinding,
    pub params: GroupSendParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    #[serde(
        default,
        alias = "handedBack",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub handed_back: bool,
}

impl GroupSendIntent {
    pub fn effective_attempts(&self) -> u32 {
        self.attempts.unwrap_or(1)
    }

    #[allow(dead_code)]
    pub fn text(&self) -> Option<&str> {
        self.params
            .payload
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    }

    pub fn thread_id(&self) -> Option<&str> {
        self.params
            .payload
            .get("thread_id")
            .and_then(Value::as_str)
            .filter(|thread| !thread.is_empty())
    }

    pub fn payload_text(&self) -> Option<&str> {
        self.params.payload.get("text").and_then(Value::as_str)
    }

    pub fn attachments(&self) -> Vec<hermes_protocol::GroupAttachmentManifest> {
        self.params
            .payload
            .get("attachments")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|value| {
                        hermes_protocol::parse_group_attachment_manifest(value, true).ok()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct GroupSendJournal {
    path: Option<PathBuf>,
}

impl GroupSendJournal {
    pub fn default_path() -> Option<PathBuf> {
        crate::preferences::default_path().and_then(|prefs| {
            prefs
                .parent()
                .map(|dir| dir.join("group-send-journal.json"))
        })
    }

    #[allow(dead_code)]
    pub fn at(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub fn from_config() -> Self {
        Self {
            path: Self::default_path(),
        }
    }

    #[allow(dead_code)]
    pub fn disabled() -> Self {
        Self { path: None }
    }

    #[allow(dead_code)]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn require_path(&self) -> Result<&Path, GroupSendJournalError> {
        self.path
            .as_deref()
            .ok_or(GroupSendJournalError(GROUP_SEND_JOURNAL_READ_ERROR))
    }

    pub fn journal_key(binding: &GroupRoomBinding) -> Result<String, GroupSendJournalError> {
        let parts = [&binding.connection_id, &binding.profile, &binding.room_id];
        if parts.iter().any(|part| part.trim().is_empty()) {
            return Err(GroupSendJournalError(GROUP_SEND_ROUTE_REQUIRED));
        }
        serde_json::to_string(&json!([
            GROUP_SEND_JOURNAL_VERSION,
            binding.connection_id,
            binding.profile,
            binding.room_id
        ]))
        .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_READ_ERROR))
    }

    fn read_raw(&self) -> Result<Map<String, Value>, GroupSendJournalError> {
        let path = self.require_path()?;
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Map::new());
            }
            Err(_) => return Err(GroupSendJournalError(GROUP_SEND_JOURNAL_READ_ERROR)),
        };
        let value: Value = serde_json::from_str(&text)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_UNREADABLE))?;
        match value {
            Value::Object(map) => Ok(map),
            _ => Err(GroupSendJournalError(GROUP_SEND_JOURNAL_UNREADABLE)),
        }
    }

    fn validate_entry(
        binding: &GroupRoomBinding,
        key: &str,
        value: &Value,
    ) -> Result<GroupSendIntent, GroupSendJournalError> {
        let intent: GroupSendIntent = serde_json::from_value(value.clone())
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_UNREADABLE))?;
        let entry_binding = GroupRoomBinding {
            connection_id: intent.binding.connection_id.clone(),
            profile: intent.binding.profile.clone(),
            room_id: intent.binding.room_id.clone(),
        };
        let entry_key = Self::journal_key(&entry_binding)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_UNREADABLE))?;
        let payload_ok = intent.params.payload.is_object()
            && intent
                .params
                .payload
                .get("text")
                .is_none_or(Value::is_string)
            && match intent.params.payload.get("attachments") {
                None => true,
                Some(Value::Array(items)) => {
                    let mut manifests = Vec::with_capacity(items.len());
                    for item in items {
                        match hermes_protocol::parse_group_attachment_manifest(item, true) {
                            Ok(manifest) => manifests.push(manifest),
                            Err(_) => {
                                return Err(GroupSendJournalError(GROUP_SEND_JOURNAL_UNREADABLE));
                            }
                        }
                    }
                    hermes_protocol::validate_group_attachment_manifests(&manifests).is_ok()
                }
                Some(_) => false,
            };
        let event_ok = !intent.params.event_id.trim().is_empty();
        let attempts_ok = intent
            .attempts
            .is_none_or(|attempts| attempts <= i32::MAX as u32);
        let handback_ok = !intent.handed_back || intent.attempts == Some(0);
        if entry_key != key
            || intent.binding.room_id.trim().is_empty()
            || intent.params.room_id != binding.room_id
            || !event_ok
            || !payload_ok
            || !attempts_ok
            || !handback_ok
        {
            return Err(GroupSendJournalError(GROUP_SEND_JOURNAL_UNREADABLE));
        }
        Ok(intent)
    }

    fn lock(&self, path: &Path) -> Result<JournalLock, GroupSendJournalError> {
        let parent = path
            .parent()
            .ok_or(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        fs::create_dir_all(parent)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("group-send-journal.json");
        let lock_path = parent.join(format!(".{name}.lock"));
        for _ in 0..400 {
            match fs::create_dir(&lock_path) {
                Ok(()) => return Ok(JournalLock { path: lock_path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return Err(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR)),
            }
        }
        Err(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))
    }

    fn write_raw(
        &self,
        path: &Path,
        map: &Map<String, Value>,
    ) -> Result<(), GroupSendJournalError> {
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let parent = path
            .parent()
            .ok_or(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        let temp = parent.join(format!(
            ".group-send-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let text = serde_json::to_string(map)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        fs::rename(&temp, path).map_err(|error| {
            let _ = fs::remove_file(&temp);
            let _ = error;
            GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR)
        })
    }

    fn cas_key(
        &self,
        key: &str,
        expected: Option<&Value>,
        next: Option<&Value>,
    ) -> Result<(bool, Option<Value>), GroupSendJournalError> {
        let path = self.require_path()?;
        let _lock = self.lock(path)?;
        let mut map = self.read_raw()?;
        let current = map.get(key).cloned();
        if current.as_ref() != expected {
            return Ok((false, current));
        }
        match next {
            Some(value) => {
                map.insert(key.to_owned(), value.clone());
            }
            None => {
                map.remove(key);
            }
        }
        self.write_raw(path, &map)?;
        Ok((true, next.cloned()))
    }

    pub fn read_intent(
        &self,
        binding: &GroupRoomBinding,
    ) -> Result<Option<GroupSendIntent>, GroupSendJournalError> {
        let key = Self::journal_key(binding)?;
        let map = self.read_raw()?;
        match map.get(&key) {
            None => Ok(None),
            Some(value) => Self::validate_entry(binding, &key, value).map(Some),
        }
    }

    fn fresh_intent(binding: &GroupRoomBinding, payload: Map<String, Value>) -> GroupSendIntent {
        let event_id = group_send_event_id();
        let mut payload = payload;
        let thread_missing = payload.get("thread_id").is_none_or(Value::is_null);
        if thread_missing {
            payload.insert("thread_id".to_owned(), Value::String(event_id.clone()));
        }
        GroupSendIntent {
            binding: GroupSendBinding::from(binding),
            params: GroupSendParams {
                room_id: binding.room_id.clone(),
                event_id,
                payload: Value::Object(payload),
            },
            attempts: Some(0),
            handed_back: false,
        }
    }

    pub fn prepare(
        &self,
        binding: &GroupRoomBinding,
        payload: Map<String, Value>,
    ) -> Result<GroupSendIntent, GroupSendJournalError> {
        if let Some(existing) = self.read_intent(binding)? {
            return Ok(existing);
        }
        let key = Self::journal_key(binding)?;
        let fresh = Self::fresh_intent(binding, payload);
        let value = serde_json::to_value(&fresh)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        let (applied, current) = self.cas_key(&key, None, Some(&value))?;
        if applied {
            Ok(fresh)
        } else {
            let current = current.ok_or(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
            Self::validate_entry(binding, &key, &current)
        }
    }

    pub fn replace(
        &self,
        binding: &GroupRoomBinding,
        event_id: &str,
        payload: Map<String, Value>,
    ) -> Result<Option<GroupSendIntent>, GroupSendJournalError> {
        let key = Self::journal_key(binding)?;
        let Some(existing) = self.read_intent(binding)? else {
            return Ok(None);
        };
        if existing.params.event_id != event_id {
            return Ok(None);
        }
        if existing.attempts != Some(0) {
            return Ok(Some(existing));
        }
        let fresh = Self::fresh_intent(binding, payload);
        let expected = serde_json::to_value(&existing)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        let next = serde_json::to_value(&fresh)
            .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
        let (applied, current) = self.cas_key(&key, Some(&expected), Some(&next))?;
        if applied {
            return Ok(Some(fresh));
        }
        let Some(current) = current else {
            return Ok(None);
        };
        let stored = Self::validate_entry(binding, &key, &current)?;
        Ok((stored.params.event_id == event_id).then_some(stored))
    }

    pub fn retire(
        &self,
        binding: &GroupRoomBinding,
        event_id: &str,
    ) -> Result<(), GroupSendJournalError> {
        let key = Self::journal_key(binding)?;
        for _ in 0..64 {
            let Some(existing) = self.read_intent(binding)? else {
                return Ok(());
            };
            if existing.params.event_id != event_id {
                return Ok(());
            }
            let expected = serde_json::to_value(&existing)
                .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
            if self.cas_key(&key, Some(&expected), None)?.0 {
                return Ok(());
            }
        }
        Err(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))
    }

    /// Count one request that may post `event_id` before it leaves. `None` means the slot no
    /// longer holds that intent (another window finished/replaced it).
    pub fn attempt(
        &self,
        binding: &GroupRoomBinding,
        event_id: &str,
    ) -> Result<Option<GroupSendIntent>, GroupSendJournalError> {
        let key = Self::journal_key(binding)?;
        for _ in 0..64 {
            let Some(existing) = self.read_intent(binding)? else {
                return Ok(None);
            };
            if existing.params.event_id != event_id {
                return Ok(None);
            }
            let attempts = existing.effective_attempts();
            let mut next = existing.clone();
            next.attempts = Some(attempts.saturating_add(1));
            next.handed_back = false;
            let expected = serde_json::to_value(&existing)
                .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
            let value = serde_json::to_value(&next)
                .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
            if self.cas_key(&key, Some(&expected), Some(&value))?.0 {
                return Ok(Some(next));
            }
        }
        Err(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))
    }

    /// Withdraw one request proven to have admitted nothing. Returns the remaining attempts
    /// that may have posted the intent (`0` => stored as `handed_back`), or `None` if the slot
    /// no longer holds this event id.
    pub fn withdraw(
        &self,
        binding: &GroupRoomBinding,
        event_id: &str,
    ) -> Result<Option<GroupSendIntent>, GroupSendJournalError> {
        let key = Self::journal_key(binding)?;
        for _ in 0..64 {
            let Some(existing) = self.read_intent(binding)? else {
                return Ok(None);
            };
            if existing.params.event_id != event_id {
                return Ok(None);
            }
            if existing.attempts.is_none() || existing.effective_attempts() == 0 {
                return Ok(Some(existing));
            }
            let attempts = existing.effective_attempts();
            let mut next = existing.clone();
            next.attempts = Some(attempts - 1);
            next.handed_back = attempts == 1;
            let expected = serde_json::to_value(&existing)
                .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
            let value = serde_json::to_value(&next)
                .map_err(|_| GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))?;
            if self.cas_key(&key, Some(&expected), Some(&value))?.0 {
                return Ok(Some(next));
            }
        }
        Err(GroupSendJournalError(GROUP_SEND_JOURNAL_WRITE_ERROR))
    }
}

struct JournalLock {
    path: PathBuf,
}

impl Drop for JournalLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// UUID-v4-shaped opaque idempotency key (time + pid + process counter).
pub fn group_send_event_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    fn splitmix64(mut z: u64) -> u64 {
        z = z.wrapping_add(0x9e3779b97f4a7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    let a = splitmix64(nanos ^ counter.rotate_left(17) ^ pid.rotate_left(41));
    let b = splitmix64(a ^ pid ^ counter.wrapping_mul(0x9e3779b97f4a7c15));
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_be_bytes());
    bytes[8..].copy_from_slice(&b.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}
