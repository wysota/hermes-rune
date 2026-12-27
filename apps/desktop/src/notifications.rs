//! Native system notifications: safe preference flags, a replaceable backend (Rune's
//! `rune-notify` in the app, a recording mock in tests), dedupe/throttle and click routing.
//!
//! The layer never panics or blocks the UI thread. When no OS notification service is
//! available it reports `Unsupported` and every caller degrades safely. Notification payloads
//! carry only a title, a short redacted body and non-secret routing identifiers (profile,
//! session or room id); prompt text, credentials and command arguments never reach the OS.

use std::collections::HashMap;
#[cfg(test)]
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Dedupe window for a stable notification key (reconnect/replay must not repeat an alert).
pub const DEDUPE_WINDOW_SECONDS: f64 = 600.0;
/// Minimum spacing between two non-duplicate notifications of the same kind/route.
pub const THROTTLE_WINDOW_SECONDS: f64 = 2.0;
/// Upper bound on remembered dedupe keys.
pub const DEDUPE_CAPACITY: usize = 512;
/// Maximum characters kept from a redacted snippet.
pub const SNIPPET_MAX_CHARS: usize = 140;

/// Independent notification categories. Each one has a persisted safe boolean switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NotificationKind {
    TurnDone,
    TurnError,
    Input,
    Approval,
    GroupAttention,
    BackgroundDone,
}

impl NotificationKind {
    pub const ALL: [Self; 6] = [
        Self::TurnDone,
        Self::TurnError,
        Self::Input,
        Self::Approval,
        Self::GroupAttention,
        Self::BackgroundDone,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::TurnDone => "turn_done",
            Self::TurnError => "turn_error",
            Self::Input => "input",
            Self::Approval => "approval",
            Self::GroupAttention => "group_attention",
            Self::BackgroundDone => "background_done",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::TurnDone => "Turn finished",
            Self::TurnError => "Turn failed",
            Self::Input => "Clarify / question",
            Self::Approval => "Approvals",
            Self::GroupAttention => "Group chat needs attention",
            Self::BackgroundDone => "Scheduled / background tasks",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::TurnDone => "A reply finished while the app is in the background.",
            Self::TurnError => "A turn failed while the app is in the background.",
            Self::Input => "Hermes asked a clarify question.",
            Self::Approval => "A tool approval is waiting for a decision.",
            Self::GroupAttention => "A group room has a pending action or is blocked.",
            Self::BackgroundDone => "A tracked scheduled or background task finished.",
        }
    }

    #[allow(dead_code)]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Safe, non-secret preferences persisted in `preferences.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPrefs {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_kinds")]
    pub kinds: std::collections::BTreeMap<String, bool>,
}

fn default_true() -> bool {
    true
}

fn default_kinds() -> std::collections::BTreeMap<String, bool> {
    NotificationKind::ALL
        .into_iter()
        .map(|kind| (kind.id().to_owned(), true))
        .collect()
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            kinds: default_kinds(),
        }
    }
}

impl NotificationPrefs {
    /// Fill every known kind that an older preferences file omitted (defaults on) and drop
    /// unknown keys.
    pub fn sanitized(mut self) -> Self {
        let mut kinds = std::collections::BTreeMap::new();
        for kind in NotificationKind::ALL {
            let enabled = self.kinds.get(kind.id()).copied().unwrap_or(true);
            kinds.insert(kind.id().to_owned(), enabled);
        }
        self.kinds = kinds;
        self
    }

    pub fn kind_enabled(&self, kind: NotificationKind) -> bool {
        self.kinds.get(kind.id()).copied().unwrap_or(true)
    }

    pub fn set_kind(&mut self, kind: NotificationKind, enabled: bool) {
        for known in NotificationKind::ALL {
            self.kinds.entry(known.id().to_owned()).or_insert(true);
        }
        self.kinds
            .retain(|key, _| NotificationKind::ALL.iter().any(|known| known.id() == key));
        self.kinds.insert(kind.id().to_owned(), enabled);
    }
}

/// Readable availability/permission state shown in Settings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NotificationAvailability {
    #[default]
    Unknown,
    Available,
    Denied,
    Unsupported,
}

impl NotificationAvailability {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unknown => "Checking notification service…",
            Self::Available => "Available",
            Self::Denied => "Blocked in system settings",
            Self::Unsupported => "Unsupported — no notification service",
        }
    }
}

/// Non-secret click target carried in the notification's string user info.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationRoute {
    Session {
        profile: String,
        session_id: String,
    },
    Inbox {
        profile: String,
        session_id: String,
    },
    GroupRoom {
        connection_id: String,
        profile: String,
        room_id: String,
    },
    None,
}

impl NotificationRoute {
    pub fn info(&self) -> Vec<(String, String)> {
        let mut info = Vec::new();
        match self {
            Self::Session {
                profile,
                session_id,
            } => {
                info.push(("route".to_owned(), "session".to_owned()));
                info.push(("profile".to_owned(), profile.clone()));
                info.push(("session_id".to_owned(), session_id.clone()));
            }
            Self::Inbox {
                profile,
                session_id,
            } => {
                info.push(("route".to_owned(), "inbox".to_owned()));
                info.push(("profile".to_owned(), profile.clone()));
                info.push(("session_id".to_owned(), session_id.clone()));
            }
            Self::GroupRoom {
                connection_id,
                profile,
                room_id,
            } => {
                info.push(("route".to_owned(), "group".to_owned()));
                info.push(("profile".to_owned(), profile.clone()));
                info.push(("connection_id".to_owned(), connection_id.clone()));
                info.push(("room_id".to_owned(), room_id.clone()));
            }
            Self::None => {}
        }
        info
    }

    pub fn from_info(info: &[(String, String)]) -> Self {
        let get = |key: &str| {
            info.iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.trim())
                .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
                .map(str::to_owned)
        };
        let profile = get("profile").unwrap_or_default();
        match get("route").as_deref() {
            Some("session") => get("session_id").map_or(Self::None, |session_id| Self::Session {
                profile,
                session_id,
            }),
            Some("inbox") => get("session_id").map_or(Self::None, |session_id| Self::Inbox {
                profile,
                session_id,
            }),
            Some("group") => match (get("connection_id"), get("room_id")) {
                (Some(connection_id), Some(room_id)) => Self::GroupRoom {
                    connection_id,
                    profile,
                    room_id,
                },
                _ => Self::None,
            },
            _ => Self::None,
        }
    }

    pub fn cache_key(&self) -> String {
        match self {
            Self::Session {
                profile,
                session_id,
            } => format!("session:{profile}:{session_id}"),
            Self::Inbox {
                profile,
                session_id,
            } => format!("inbox:{profile}:{session_id}"),
            Self::GroupRoom {
                connection_id,
                profile,
                room_id,
            } => format!("group:{connection_id}:{profile}:{room_id}"),
            Self::None => "none".to_owned(),
        }
    }
}

/// One notification handed to the platform backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeNotification {
    pub id: String,
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    pub group: Option<String>,
    pub icon: Option<String>,
    pub sound: bool,
    pub info: Vec<(String, String)>,
}

/// Embedded app icon used as the per-notification avatar/icon where the OS supports it.
pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icons/tray-44.png");

/// What the user clicked (id plus the non-secret string user info from the notification).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationClick {
    pub id: String,
    pub info: Vec<(String, String)>,
}

impl NotificationClick {
    pub fn route(&self) -> NotificationRoute {
        NotificationRoute::from_info(&self.info)
    }
}

/// Request built by a trigger and filtered by the shared service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    pub group: Option<String>,
    pub route: NotificationRoute,
    pub dedupe_key: String,
    /// Optional stable id hint (for example the gateway prompt id).
    pub id_hint: Option<String>,
}

impl NotificationRequest {
    pub fn new(
        kind: NotificationKind,
        title: impl Into<String>,
        body: impl Into<String>,
        route: NotificationRoute,
        dedupe_key: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            title: title.into(),
            body: body.into(),
            group: None,
            route,
            dedupe_key: dedupe_key.into(),
            id_hint: None,
        }
    }

    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn id_hint(mut self, hint: impl Into<String>) -> Self {
        self.id_hint = Some(hint.into());
        self
    }

    fn into_notification(self, sound: bool) -> NativeNotification {
        let id = match self.id_hint.filter(|hint| !hint.trim().is_empty()) {
            Some(hint) => format!("hermes-rune:{}:{}", self.kind.id(), safe_id_part(&hint)),
            None => format!(
                "hermes-rune:{}:{:016x}",
                self.kind.id(),
                stable_hash(&self.dedupe_key)
            ),
        };
        let mut info = self.route.info();
        info.push(("kind".to_owned(), self.kind.id().to_owned()));
        NativeNotification {
            id,
            kind: self.kind,
            title: self.title,
            body: self.body,
            group: self.group,
            icon: Some("hermes-rune".to_owned()),
            sound,
            info,
        }
    }
}

fn safe_id_part(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "notification".to_owned()
    } else {
        out
    }
}

fn stable_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Backend failure classes. `Unsupported`/`Denied` are safe, expected states; `Failed` carries a
/// short safe message, never raw transport data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationError {
    Unsupported,
    #[allow(dead_code)]
    Denied,
    Failed(String),
}

pub trait NotificationBackend: Send + Sync {
    fn availability(&self) -> NotificationAvailability;
    fn post(&self, notification: &NativeNotification) -> Result<(), NotificationError>;
}

/// Production backend backed by Rune's safe `rune-notify` crate (D-Bus on Linux).
#[derive(Debug, Default)]
pub struct RuneNotificationBackend;

impl NotificationBackend for RuneNotificationBackend {
    fn availability(&self) -> NotificationAvailability {
        if rune_notify::available() {
            NotificationAvailability::Available
        } else {
            NotificationAvailability::Unsupported
        }
    }

    fn post(&self, notification: &NativeNotification) -> Result<(), NotificationError> {
        let mut note =
            rune_notify::Notification::new(notification.id.clone(), notification.title.clone())
                .body(notification.body.clone())
                .avatar(rune_notify::NotificationImage::png(APP_ICON_PNG.to_vec()))
                .sound(notification.sound);
        if let Some(group) = notification
            .group
            .as_deref()
            .filter(|group| !group.is_empty())
        {
            note = note.group(group);
        }
        if matches!(
            notification.kind,
            NotificationKind::Input | NotificationKind::Approval | NotificationKind::GroupAttention
        ) {
            note = note.urgency(rune_notify::Urgency::TimeSensitive);
        }
        for (key, value) in &notification.info {
            note = note.info(key.clone(), value.clone());
        }
        let available = rune_notify::available();
        if rune_notify::post(&note) {
            Ok(())
        } else if available {
            Err(NotificationError::Failed(
                "the notification service refused the notification".to_owned(),
            ))
        } else {
            Err(NotificationError::Unsupported)
        }
    }
}

/// Recording backend for state/UI tests. Cloneable; every clone shares the same records.
#[cfg(test)]
#[derive(Debug, Default, Clone)]
pub struct MockNotificationBackend {
    inner: Arc<Mutex<MockNotificationState>>,
}

#[cfg(test)]
#[derive(Debug, Default)]
struct MockNotificationState {
    availability: MockAvailability,
    posted: Vec<NativeNotification>,
    fail_with: Option<String>,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
enum MockAvailability {
    #[default]
    Available,
    Unsupported,
    Denied,
}

#[cfg(test)]
impl MockNotificationBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_unsupported(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .availability = MockAvailability::Unsupported;
    }

    pub fn set_denied(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .availability = MockAvailability::Denied;
    }

    pub fn set_available(&self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .availability = MockAvailability::Available;
    }

    pub fn set_failure(&self, message: Option<&str>) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fail_with = message.map(str::to_owned);
    }

    pub fn posted(&self) -> Vec<NativeNotification> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .posted
            .clone()
    }
}

#[cfg(test)]
impl NotificationBackend for MockNotificationBackend {
    fn availability(&self) -> NotificationAvailability {
        match self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .availability
        {
            MockAvailability::Available => NotificationAvailability::Available,
            MockAvailability::Unsupported => NotificationAvailability::Unsupported,
            MockAvailability::Denied => NotificationAvailability::Denied,
        }
    }

    fn post(&self, notification: &NativeNotification) -> Result<(), NotificationError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.availability {
            MockAvailability::Available => {}
            MockAvailability::Unsupported => return Err(NotificationError::Unsupported),
            MockAvailability::Denied => return Err(NotificationError::Denied),
        }
        if let Some(message) = inner.fail_with.clone() {
            return Err(NotificationError::Failed(message));
        }
        inner.posted.push(notification.clone());
        Ok(())
    }
}

/// Result of one dispatch, used for the Settings test button and state tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationOutcome {
    Sent,
    Disabled,
    KindDisabled,
    Unsupported,
    Denied,
    Duplicate,
    Throttled,
    Error(String),
}

impl NotificationOutcome {
    pub fn was_sent(&self) -> bool {
        matches!(self, Self::Sent)
    }

    pub fn message(&self) -> String {
        match self {
            Self::Sent => "Test notification sent.".to_owned(),
            Self::Disabled => "Native notifications are turned off.".to_owned(),
            Self::KindDisabled => "This notification kind is turned off.".to_owned(),
            Self::Unsupported => {
                "Notifications are unsupported on this system (no notification service is available)."
                    .to_owned()
            }
            Self::Denied => "Notifications are blocked in system settings.".to_owned(),
            Self::Duplicate => "A matching notification was already sent.".to_owned(),
            Self::Throttled => "A similar notification was sent moments ago.".to_owned(),
            Self::Error(message) => format!("Test notification failed: {message}"),
        }
    }
}

/// Shared notification layer: backend, cached availability, dedupe and throttle.
pub struct NotificationService {
    backend: Box<dyn NotificationBackend>,
    availability: NotificationAvailability,
    dedupe: HashMap<String, f64>,
    throttle: HashMap<String, f64>,
}

impl std::fmt::Debug for NotificationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationService")
            .field("availability", &self.availability)
            .field("dedupe", &self.dedupe.len())
            .field("throttle", &self.throttle.len())
            .finish()
    }
}

impl Default for NotificationService {
    fn default() -> Self {
        Self::with_backend(Box::new(RuneNotificationBackend))
    }
}

impl NotificationService {
    pub fn with_backend(backend: Box<dyn NotificationBackend>) -> Self {
        Self {
            backend,
            availability: NotificationAvailability::Unknown,
            dedupe: HashMap::new(),
            throttle: HashMap::new(),
        }
    }

    pub fn refresh_availability(&mut self) -> NotificationAvailability {
        let backend = self.backend.availability();
        // An explicit permission denial reported by the OS stays visible until the system
        // permission callback says otherwise; the D-Bus probe alone cannot distinguish it.
        if !(matches!(self.availability, NotificationAvailability::Denied)
            && matches!(backend, NotificationAvailability::Unsupported))
        {
            self.availability = backend;
        }
        self.availability.clone()
    }

    pub fn set_availability(&mut self, availability: NotificationAvailability) {
        self.availability = availability;
    }

    pub fn availability(&self) -> &NotificationAvailability {
        &self.availability
    }

    /// Map the platform permission callback onto the safe availability state.
    pub fn availability_from_permission(
        permission: rune_notify::Permission,
    ) -> NotificationAvailability {
        match permission {
            rune_notify::Permission::Allowed | rune_notify::Permission::Provisional => {
                NotificationAvailability::Available
            }
            rune_notify::Permission::Denied => NotificationAvailability::Denied,
            rune_notify::Permission::NotDetermined => NotificationAvailability::Unknown,
            rune_notify::Permission::Unavailable => NotificationAvailability::Unsupported,
            _ => NotificationAvailability::Unknown,
        }
    }

    #[cfg(test)]
    pub fn clear_history(&mut self) {
        self.dedupe.clear();
        self.throttle.clear();
    }

    /// Dispatch one trigger after applying master/kind switches, availability, dedupe and
    /// throttle. Dedupe keys are stable across reconnect/replay; a throttled key is per
    /// kind+route so unrelated sessions still alert.
    pub fn dispatch(
        &mut self,
        prefs: &NotificationPrefs,
        request: NotificationRequest,
        sound: bool,
        now: f64,
    ) -> NotificationOutcome {
        self.availability = self.backend.availability();
        if !prefs.enabled {
            return NotificationOutcome::Disabled;
        }
        if !prefs.kind_enabled(request.kind) {
            return NotificationOutcome::KindDisabled;
        }
        match self.availability {
            NotificationAvailability::Available => {}
            NotificationAvailability::Denied => return NotificationOutcome::Denied,
            NotificationAvailability::Unsupported | NotificationAvailability::Unknown => {
                return NotificationOutcome::Unsupported;
            }
        }
        self.prune(now);
        if let Some(last) = self.dedupe.get(&request.dedupe_key)
            && now - *last < DEDUPE_WINDOW_SECONDS
        {
            return NotificationOutcome::Duplicate;
        }
        let throttle_key = format!("{}:{}", request.kind.id(), request.route.cache_key());
        if let Some(last) = self.throttle.get(&throttle_key)
            && now - *last < THROTTLE_WINDOW_SECONDS
        {
            return NotificationOutcome::Throttled;
        }
        let dedupe_key = request.dedupe_key.clone();
        let notification = request.into_notification(sound);
        match self.backend.post(&notification) {
            Ok(()) => {
                self.dedupe.insert(dedupe_key, now);
                self.throttle.insert(throttle_key, now);
                self.prune(now);
                NotificationOutcome::Sent
            }
            Err(NotificationError::Unsupported) => {
                self.availability = NotificationAvailability::Unsupported;
                NotificationOutcome::Unsupported
            }
            Err(NotificationError::Denied) => {
                self.availability = NotificationAvailability::Denied;
                NotificationOutcome::Denied
            }
            Err(NotificationError::Failed(message)) => NotificationOutcome::Error(message),
        }
    }

    /// Send the Settings test notification. It checks OS availability but ignores the master and
    /// per-kind switches so the user can verify delivery even before enabling a kind.
    pub fn dispatch_test(&mut self, sound: bool, now: f64) -> NotificationOutcome {
        self.availability = self.backend.availability();
        match self.availability {
            NotificationAvailability::Available => {}
            NotificationAvailability::Denied => return NotificationOutcome::Denied,
            NotificationAvailability::Unsupported | NotificationAvailability::Unknown => {
                return NotificationOutcome::Unsupported;
            }
        }
        let id = format!("hermes-rune:test:{}", (now * 1000.0).round() as i64);
        let notification = NativeNotification {
            id,
            kind: NotificationKind::TurnDone,
            title: "Hermes Rune".to_owned(),
            body: "Test notification from Hermes Rune.".to_owned(),
            group: Some("hermes-rune-test".to_owned()),
            icon: Some("hermes-rune".to_owned()),
            sound,
            info: vec![("kind".to_owned(), "test".to_owned())],
        };
        match self.backend.post(&notification) {
            Ok(()) => NotificationOutcome::Sent,
            Err(NotificationError::Unsupported) => {
                self.availability = NotificationAvailability::Unsupported;
                NotificationOutcome::Unsupported
            }
            Err(NotificationError::Denied) => {
                self.availability = NotificationAvailability::Denied;
                NotificationOutcome::Denied
            }
            Err(NotificationError::Failed(message)) => NotificationOutcome::Error(message),
        }
    }

    fn prune(&mut self, now: f64) {
        self.dedupe
            .retain(|_, seen| now - *seen < DEDUPE_WINDOW_SECONDS);
        self.throttle
            .retain(|_, seen| now - *seen < THROTTLE_WINDOW_SECONDS);
        if self.dedupe.len() > DEDUPE_CAPACITY {
            let mut entries: Vec<(String, f64)> = self.dedupe.drain().collect();
            entries.sort_by(|a, b| b.1.total_cmp(&a.1));
            entries.truncate(DEDUPE_CAPACITY);
            self.dedupe = entries.into_iter().collect();
        }
    }
}

/// Normalize whitespace, strip control characters, redact credentials/URLs and shorten a
/// snippet for a notification body. Over-redaction is intentional.
pub fn redact_notification_text(raw: &str, max_chars: usize) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut last_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !last_space && !normalized.is_empty() {
                normalized.push(' ');
                last_space = true;
            }
        } else {
            normalized.push(ch);
            last_space = false;
        }
    }
    let mut redacted = crate::group_content::redact_group_text(normalized.trim());
    for token in redacted
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';' | '(' | ')'))
        .filter(|token| credential_shaped(token))
        .map(str::to_owned)
        .collect::<Vec<_>>()
    {
        redacted = redacted.replace(&token, "••••");
    }
    let trimmed = redacted.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn credential_shaped(token: &str) -> bool {
    let token = token.trim_matches(|ch: char| matches!(ch, '.' | ':' | '[' | ']' | '{' | '}'));
    token.len() >= 12
        && (token.starts_with("sk-")
            || token.starts_with("sk_live_")
            || token.starts_with("sk_test_")
            || token.starts_with("rk_live_")
            || token.starts_with("ghp_")
            || token.starts_with("gho_")
            || token.starts_with("ghu_")
            || token.starts_with("github_pat_")
            || token.starts_with("xoxb-")
            || token.starts_with("xoxp-")
            || token.starts_with("AKIA")
            || token.starts_with("AIza"))
}

/// Short safe session/room title: single line, redacted and capped.
pub fn safe_label(raw: &str, max_chars: usize) -> String {
    redact_notification_text(raw, max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(
        kind: NotificationKind,
        dedupe: &str,
        route: NotificationRoute,
    ) -> NotificationRequest {
        NotificationRequest::new(kind, "Title", "Body", route, dedupe)
    }

    #[test]
    fn preferences_default_on_roundtrip_booleans_only() {
        let prefs = NotificationPrefs::default();
        assert!(prefs.enabled);
        for kind in NotificationKind::ALL {
            assert!(prefs.kind_enabled(kind));
        }
        let mut custom = prefs.clone();
        custom.enabled = false;
        custom.set_kind(NotificationKind::Approval, false);
        let json = serde_json::to_string(&custom).unwrap();
        assert!(json.contains("\"enabled\":false"));
        assert!(json.contains("\"approval\":false"));
        assert!(!json.contains("token"));
        assert!(!json.contains("prompt"));
        let restored: NotificationPrefs = serde_json::from_str(&json).unwrap();
        assert!(!restored.enabled);
        assert!(!restored.kind_enabled(NotificationKind::Approval));
        assert!(restored.kind_enabled(NotificationKind::TurnDone));
        let legacy: NotificationPrefs = serde_json::from_str("{}").unwrap();
        assert!(legacy.enabled);
        assert!(legacy.kind_enabled(NotificationKind::Input));
        let sanitized = NotificationPrefs {
            enabled: true,
            kinds: [("unknown".to_owned(), false)].into_iter().collect(),
        }
        .sanitized();
        assert!(!sanitized.kinds.contains_key("unknown"));
        assert_eq!(sanitized.kinds.len(), NotificationKind::ALL.len());
    }

    #[test]
    fn dispatch_respects_master_kind_availability_dedupe_and_throttle() {
        let mock = MockNotificationBackend::new();
        let mut service = NotificationService::with_backend(Box::new(mock.clone()));
        let route = NotificationRoute::Session {
            profile: "default".to_owned(),
            session_id: "s-1".to_owned(),
        };
        let mut prefs = NotificationPrefs::default();
        let req = |key: &str| request(NotificationKind::TurnDone, key, route.clone());

        assert_eq!(
            service.dispatch(&prefs, req("k1"), false, 100.0),
            NotificationOutcome::Sent
        );
        assert_eq!(
            service.dispatch(&prefs, req("k1"), false, 101.0),
            NotificationOutcome::Duplicate
        );
        assert_eq!(
            service.dispatch(&prefs, req("k2"), false, 101.5),
            NotificationOutcome::Throttled
        );
        assert_eq!(
            service.dispatch(&prefs, req("k2"), false, 103.0),
            NotificationOutcome::Sent
        );
        assert_eq!(mock.posted().len(), 2);

        prefs.enabled = false;
        assert_eq!(
            service.dispatch(&prefs, req("k3"), false, 200.0),
            NotificationOutcome::Disabled
        );
        prefs.enabled = true;
        prefs.set_kind(NotificationKind::Approval, false);
        assert_eq!(
            service.dispatch(
                &prefs,
                request(NotificationKind::Approval, "approval-1", route.clone()),
                false,
                200.0
            ),
            NotificationOutcome::KindDisabled
        );
        assert_eq!(mock.posted().len(), 2);

        mock.set_unsupported();
        assert_eq!(
            service.dispatch(&prefs, req("k4"), false, 300.0),
            NotificationOutcome::Unsupported
        );
        mock.set_denied();
        assert_eq!(
            service.dispatch(&prefs, req("k5"), false, 400.0),
            NotificationOutcome::Denied
        );
        mock.set_available();
        mock.set_failure(Some("broker rejected"));
        assert_eq!(
            service.dispatch(&prefs, req("k6"), false, 500.0),
            NotificationOutcome::Error("broker rejected".to_owned())
        );
        assert_eq!(mock.posted().len(), 2);
    }

    #[test]
    fn test_notification_reports_success_error_and_unsupported() {
        let mock = MockNotificationBackend::new();
        let mut service = NotificationService::with_backend(Box::new(mock.clone()));
        assert_eq!(service.dispatch_test(true, 10.0), NotificationOutcome::Sent);
        let posted = mock.posted();
        assert_eq!(posted.len(), 1);
        assert!(posted[0].sound);
        assert_eq!(posted[0].title, "Hermes Rune");
        mock.set_failure(Some("dbus unavailable"));
        assert!(matches!(
            service.dispatch_test(false, 11.0),
            NotificationOutcome::Error(_)
        ));
        mock.set_unsupported();
        assert_eq!(
            service.dispatch_test(false, 12.0),
            NotificationOutcome::Unsupported
        );
        assert!(
            NotificationOutcome::Unsupported
                .message()
                .contains("unsupported")
        );
    }

    #[test]
    fn click_route_info_roundtrips_and_rejects_control_characters() {
        let session = NotificationRoute::Session {
            profile: "work".to_owned(),
            session_id: "s-1".to_owned(),
        };
        assert_eq!(NotificationRoute::from_info(&session.info()), session);
        let inbox = NotificationRoute::Inbox {
            profile: "default".to_owned(),
            session_id: "cron-1".to_owned(),
        };
        assert_eq!(NotificationRoute::from_info(&inbox.info()), inbox);
        let room = NotificationRoute::GroupRoom {
            connection_id: "conn".to_owned(),
            profile: "research".to_owned(),
            room_id: "room-7".to_owned(),
        };
        assert_eq!(NotificationRoute::from_info(&room.info()), room);
        let click = NotificationClick {
            id: "n".to_owned(),
            info: session.info(),
        };
        assert_eq!(click.route(), session);
        let bad = [
            ("route".to_owned(), "session".to_owned()),
            ("profile".to_owned(), "default".to_owned()),
            ("session_id".to_owned(), "s\n1".to_owned()),
        ];
        assert_eq!(NotificationRoute::from_info(&bad), NotificationRoute::None);
    }

    #[test]
    fn payload_is_redacted_and_short_without_secrets() {
        let raw = "Done: Authorization: Bearer super-secret-token and api_key=topsecret123 plus https://user:pass@example.com/x?token=abc\n\n  extra   words";
        let safe = redact_notification_text(raw, 80);
        assert!(safe.chars().count() <= 80, "{safe}");
        assert!(!safe.contains("super-secret-token"), "{safe}");
        assert!(!safe.contains("topsecret123"), "{safe}");
        assert!(!safe.contains("user:pass"), "{safe}");
        assert!(!safe.contains("token=abc"), "{safe}");
        assert!(!safe.contains('\n'));
        let shaped = redact_notification_text("key sk-1234567890abcdefghij leaked", 120);
        assert!(!shaped.contains("sk-1234567890abcdefghij"), "{shaped}");
    }

    #[test]
    fn desktop_sources_have_no_unsafe_blocks_and_main_forbids_them() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let main = std::fs::read_to_string(dir.join("main.rs")).unwrap();
        assert!(main.contains("#![forbid(unsafe_code)]"));
        let block = concat!("unsafe", " {");
        let function = concat!("unsafe", " fn");
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                !text.contains(block) && !text.contains(function),
                "unsafe block found in {}",
                path.display()
            );
            checked += 1;
        }
        assert!(checked > 10);
    }

    #[test]
    fn notification_builds_stable_id_and_route_info() {
        let route = NotificationRoute::Session {
            profile: "default".to_owned(),
            session_id: "stored-1".to_owned(),
        };
        let req = request(NotificationKind::Input, "input:default:stored-1:p-1", route)
            .id_hint("prompt 1/2")
            .group("hermes-rune");
        let n = req.clone().into_notification(false);
        let n2 = req.into_notification(false);
        assert_eq!(n.id, n2.id);
        assert_eq!(n.title, "Title");
        assert_eq!(n.body, "Body");
        assert_eq!(n.group.as_deref(), Some("hermes-rune"));
        assert!(n.info.iter().any(|(k, v)| k == "route" && v == "session"));
        assert!(n.info.iter().any(|(k, v)| k == "kind" && v == "input"));
        assert_eq!(
            NotificationRoute::from_info(&n.info),
            NotificationRoute::Session {
                profile: "default".to_owned(),
                session_id: "stored-1".to_owned(),
            }
        );
    }
}
