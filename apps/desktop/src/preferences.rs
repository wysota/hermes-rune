//! Non-secret UI preferences persisted between runs (`preferred model`, reasoning effort, Fast).
//! Credentials, cookies, tickets and tokens are never written here.

use std::fs;
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::state::ModelChoice;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreferenceModel {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub provider_label: String,
    #[serde(default)]
    pub model: String,
}

/// Width preset for the central chat panel (transcript and composer).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatWidth {
    #[default]
    Standard,
    Wide,
    Full,
}

impl ChatWidth {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Wide => "Wide",
            Self::Full => "Full",
        }
    }

    /// Maximum content width in points, or `None` for the full available panel width.
    pub fn max_width(self) -> Option<f32> {
        match self {
            Self::Standard => Some(880.0),
            Self::Wide => Some(1200.0),
            Self::Full => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolActionPreview {
    /// Show a newly arrived action as a separate row beneath its collapsed group.
    #[default]
    Separate,
    /// Append the newly arrived action briefly to the group's header text.
    Inline,
}

/// Safe, non-secret connection descriptor persisted in preferences. Tokens and header values are
/// never stored here; they stay in memory for the running app only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedConnection {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// `local` or `remote`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub url: Option<String>,
    /// `token`, `password` or `oauth` (remote only; informational preference).
    #[serde(default)]
    pub auth_mode: String,
    /// Optional default Hermes profile for this connection.
    #[serde(default)]
    pub default_profile: Option<String>,
}

/// Non-secret gateway-owned group room owner identity persisted locally so a room created by
/// this client keeps its `(connection, profile, room id, name)` record across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedGroupRoom {
    #[serde(default)]
    pub connection_id: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub name: String,
}

/// The saved part of "Execution on this computer". Only the install id and the per-agent answers
/// (`on` or `off`; absent means not asked yet) are kept. Grants and running scripts never are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceExecutionPrefs {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub agents: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    #[serde(default)]
    pub active_profile: Option<String>,
    /// Default agent used for new chats / initial profile when set.
    #[serde(default)]
    pub default_profile: Option<String>,
    /// `Some(true)` dark, `Some(false)` light, `None` follow the system.
    #[serde(default)]
    pub appearance: Option<bool>,
    #[serde(default)]
    pub preferred_model: Option<PreferenceModel>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub fast_mode: Option<bool>,
    /// How new live tool actions are previewed while their group is collapsed.
    #[serde(default)]
    pub tool_action_preview: ToolActionPreview,
    /// Whether the app periodically checks GitHub Releases for updates.
    #[serde(default = "default_auto_check")]
    pub auto_check: bool,
    /// Last Hermes Rune version the user has seen, used to announce changes after an update.
    #[serde(default)]
    pub last_seen_version: Option<String>,
    #[serde(default = "default_true")]
    pub notification_sound: bool,
    /// Safe boolean native-notification switches: master enable plus per-kind toggles.
    #[serde(default)]
    pub notifications: crate::notifications::NotificationPrefs,
    #[serde(default)]
    pub compact_keybindings: bool,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default = "default_true")]
    pub backup_encrypted: bool,
    #[serde(default = "default_true")]
    pub plugins_enabled: bool,
    #[serde(default = "default_true")]
    pub usage_alerts: bool,
    /// Inline prompt-history ghost and next-message suggestion while typing.
    #[serde(default = "default_true")]
    pub composer_autopredict: bool,
    #[serde(default = "default_cloud_region")]
    pub cloud_region: String,
    /// Overrides for configurable global shortcuts (action id -> canonical chord).
    #[serde(default)]
    pub keybindings: BTreeMap<String, String>,
    /// Saved connections (labels/URLs/kinds only; secrets stay in memory).
    /// Width of the central chat panel.
    #[serde(default)]
    pub chat_width: ChatWidth,
    /// Compact one-line rows in the session list with the last activity time beside the title.
    #[serde(default)]
    pub compact_session_list: bool,
    #[serde(default)]
    pub connections: Vec<SavedConnection>,
    /// "Execution on this computer": this install's id and each agent's saved setting.
    #[serde(default)]
    pub device_execution: DeviceExecutionPrefs,
    /// Active saved connection id.
    #[serde(default)]
    pub active_connection: Option<String>,
    /// Per-profile pinned session ids (opaque ids only; ordered by pin priority).
    #[serde(default)]
    pub pinned_sessions: BTreeMap<String, Vec<String>>,
    /// Per-profile recent command-palette static command ids (safe metadata only, max 8).
    #[serde(default)]
    pub palette_recent: BTreeMap<String, Vec<String>>,
    /// Local owner records for group rooms created by this client (no secrets).
    #[serde(default)]
    pub group_room_owners: Vec<SavedGroupRoom>,
}

pub fn default_auto_check() -> bool {
    true
}

fn default_true() -> bool {
    true
}

fn default_locale() -> String {
    "system".to_owned()
}

fn default_cloud_region() -> String {
    "gateway".to_owned()
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            active_profile: None,
            device_execution: DeviceExecutionPrefs::default(),
            default_profile: None,
            appearance: None,
            preferred_model: None,
            reasoning_effort: None,
            fast_mode: None,
            tool_action_preview: ToolActionPreview::default(),
            auto_check: default_auto_check(),
            last_seen_version: None,
            notification_sound: true,
            notifications: crate::notifications::NotificationPrefs::default(),
            compact_keybindings: false,
            locale: "system".to_owned(),
            backup_encrypted: true,
            plugins_enabled: true,
            usage_alerts: true,
            composer_autopredict: true,
            cloud_region: default_cloud_region(),
            keybindings: BTreeMap::new(),
            chat_width: ChatWidth::default(),
            compact_session_list: false,
            connections: Vec::new(),
            active_connection: None,
            pinned_sessions: BTreeMap::new(),
            palette_recent: BTreeMap::new(),
            group_room_owners: Vec::new(),
        }
    }
}

impl Preferences {
    #[allow(clippy::too_many_arguments)]
    pub fn from_state(
        profile: &str,
        default_profile: Option<&str>,
        appearance: Option<bool>,
        choice: Option<&ModelChoice>,
        effort: &str,
        fast: bool,
        tool_action_preview: ToolActionPreview,
        auto_check: bool,
    ) -> Self {
        Self {
            device_execution: DeviceExecutionPrefs::default(),
            active_profile: Some(profile.trim().to_owned()).filter(|profile| !profile.is_empty()),
            default_profile: default_profile
                .map(str::trim)
                .filter(|profile| !profile.is_empty())
                .map(str::to_owned),
            appearance,
            preferred_model: choice.map(|choice| PreferenceModel {
                provider: choice.provider.clone(),
                provider_label: choice.provider_label.clone(),
                model: choice.model.clone(),
            }),
            reasoning_effort: Some(effort.trim().to_ascii_lowercase()),
            fast_mode: Some(fast),
            tool_action_preview,
            auto_check,
            last_seen_version: None,
            notification_sound: true,
            notifications: crate::notifications::NotificationPrefs::default(),
            compact_keybindings: false,
            locale: "system".to_owned(),
            backup_encrypted: true,
            plugins_enabled: true,
            usage_alerts: true,
            composer_autopredict: true,
            cloud_region: default_cloud_region(),
            keybindings: BTreeMap::new(),
            chat_width: ChatWidth::default(),
            compact_session_list: false,
            connections: Vec::new(),
            active_connection: None,
            pinned_sessions: BTreeMap::new(),
            palette_recent: BTreeMap::new(),
            group_room_owners: Vec::new(),
        }
    }
}

/// User config path: `$HERMES_RUNE_CONFIG_DIR/preferences.json`, else
/// `$XDG_CONFIG_HOME/hermes-rune/preferences.json`, else `$HOME/.config/hermes-rune/preferences.json`.
/// User preferences path (`preferences.json` in the user config directory).
pub fn default_path() -> Option<PathBuf> {
    config_file("preferences.json")
}

/// A file in the user config directory: `$HERMES_RUNE_CONFIG_DIR/<name>`, else
/// `$XDG_CONFIG_HOME/hermes-rune/<name>`, else `$HOME/.config/hermes-rune/<name>`.
pub fn config_file(name: &str) -> Option<PathBuf> {
    #[cfg(test)]
    {
        // Tests must never overwrite the developer's real preferences. Every unit test
        // process gets its own scratch config directory instead of reading HOME/XDG env.
        Some(
            std::env::temp_dir()
                .join(format!("hermes-rune-test-config-{}", std::process::id()))
                .join(name),
        )
    }
    #[cfg(not(test))]
    {
        if let Some(dir) = std::env::var_os("HERMES_RUNE_CONFIG_DIR")
            && !dir.is_empty()
        {
            return Some(PathBuf::from(dir).join(name));
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("hermes-rune").join(name));
        }
        std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".config")
                    .join("hermes-rune")
                    .join(name)
            })
    }
}

pub fn load() -> Preferences {
    default_path()
        .map(|path| load_from(&path))
        .unwrap_or_default()
}

pub fn load_from(path: &Path) -> Preferences {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Preferences>(&text).ok())
        .unwrap_or_default()
}

/// Remove the saved preferences file (no-op when absent).
pub fn clear() -> Result<(), String> {
    let Some(path) = default_path() else {
        return Ok(());
    };
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn save(preferences: &Preferences) -> Result<(), String> {
    let path = default_path().ok_or_else(|| "no config directory is available".to_owned())?;
    save_to(&path, preferences)
}

pub fn save_to(path: &Path, preferences: &Preferences) -> Result<(), String> {
    let Some(parent) = path.parent() else {
        return Err("preferences path has no parent directory".to_owned());
    };
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(preferences).map_err(|error| error.to_string())?;
    // Write-then-rename so a crash cannot leave a half-written preferences file.
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, text).map_err(|error| error.to_string())?;
    fs::rename(&temp, path).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_tests_use_an_isolated_preferences_path() {
        let path = default_path().expect("test config path");
        assert!(
            path.starts_with(std::env::temp_dir()),
            "tests must not point at the user's config: {path:?}"
        );
        assert!(
            path.to_string_lossy()
                .contains(&format!("hermes-rune-test-config-{}", std::process::id())),
            "unexpected test config path: {path:?}"
        );
    }

    #[test]
    fn preferences_round_trip_without_credentials() {
        let dir = std::env::temp_dir().join(format!(
            "hermes-rune-prefs-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let path = dir.join("nested").join("preferences.json");
        let prefs = Preferences {
            active_profile: Some("karolina".to_owned()),
            default_profile: Some("default".to_owned()),
            appearance: Some(true),
            preferred_model: Some(PreferenceModel {
                provider: "anthropic".to_owned(),
                provider_label: "Anthropic".to_owned(),
                model: "claude-sonnet-4.5".to_owned(),
            }),
            reasoning_effort: Some("high".to_owned()),
            fast_mode: Some(true),
            tool_action_preview: ToolActionPreview::Inline,
            auto_check: false,
            last_seen_version: Some("0.1.0".to_owned()),
            ..Preferences::default()
        };
        save_to(&path, &prefs).expect("save");
        assert_eq!(load_from(&path), prefs);
        let raw = fs::read_to_string(&path).expect("read");
        assert!(!raw.contains("password"));
        assert!(!raw.contains("cookie"));
        assert!(!raw.contains("ticket"));
        assert!(raw.contains("appearance"));
        assert!(raw.contains("tool_action_preview"));
        assert!(raw.contains("auto_check"));
        assert!(raw.contains("last_seen_version"));
        // Older preferences without auto_check keep updates enabled.
        fs::write(&path, r#"{"fast_mode":false}"#).expect("legacy prefs");
        let legacy = load_from(&path);
        assert!(legacy.auto_check);
        assert_eq!(legacy.last_seen_version, None);
        // Corrupt files fall back to defaults rather than blocking startup.
        fs::write(&path, "{not json").expect("corrupt");
        assert_eq!(load_from(&path), Preferences::default());
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn composer_autopredict_defaults_true_and_roundtrips_without_history() {
        assert!(Preferences::default().composer_autopredict);
        let legacy: Preferences = serde_json::from_str("{}").unwrap();
        assert!(legacy.composer_autopredict);
        let false_prefs = Preferences {
            composer_autopredict: false,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&false_prefs).unwrap();
        assert!(json.contains("\"composer_autopredict\":false"));
        assert!(!json.contains("prompt"));
        assert!(!json.contains("history"));
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert!(!restored.composer_autopredict);
        let true_prefs = Preferences {
            composer_autopredict: true,
            ..Preferences::default()
        };
        let restored: Preferences =
            serde_json::from_str(&serde_json::to_string(&true_prefs).unwrap()).unwrap();
        assert!(restored.composer_autopredict);
    }

    #[test]
    fn compact_session_list_defaults_off_and_roundtrips_as_safe_setting() {
        assert!(!Preferences::default().compact_session_list);
        let legacy: Preferences = serde_json::from_str("{}").unwrap();
        assert!(!legacy.compact_session_list);
        let prefs = Preferences {
            compact_session_list: true,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains("\"compact_session_list\":true"));
        assert!(!json.contains("token"));
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert!(restored.compact_session_list);
    }

    #[test]
    fn chat_width_preference_roundtrips_as_safe_setting() {
        assert_eq!(ChatWidth::default(), ChatWidth::Standard);
        let mut prefs = Preferences {
            chat_width: ChatWidth::Wide,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains("\"chat_width\":\"wide\""));
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.chat_width, ChatWidth::Wide);
        prefs.chat_width = ChatWidth::Full;
        assert_eq!(prefs.chat_width.max_width(), None);
        assert_eq!(ChatWidth::Standard.max_width(), Some(880.0));
        assert_eq!(ChatWidth::Wide.max_width(), Some(1200.0));
        let defaulted: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(defaulted.chat_width, ChatWidth::Standard);
    }

    #[test]
    fn notification_preferences_roundtrip_booleans_only() {
        let mut prefs = Preferences::default();
        assert!(prefs.notifications.enabled);
        prefs.notifications.enabled = false;
        prefs.notifications.set_kind(
            crate::notifications::NotificationKind::GroupAttention,
            false,
        );
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains("\"notifications\""));
        assert!(json.contains("\"group_attention\":false"));
        assert!(!json.contains("token"));
        assert!(!json.contains("prompt"));
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert!(!restored.notifications.enabled);
        assert!(
            !restored
                .notifications
                .kind_enabled(crate::notifications::NotificationKind::GroupAttention)
        );
        let legacy: Preferences = serde_json::from_str("{}").unwrap();
        assert!(legacy.notifications.enabled);
        assert!(
            legacy
                .notifications
                .kind_enabled(crate::notifications::NotificationKind::TurnDone)
        );
    }

    #[test]
    fn pinned_sessions_preferences_roundtrip_per_profile_without_secrets() {
        let mut prefs = Preferences::default();
        assert!(prefs.pinned_sessions.is_empty());
        prefs
            .pinned_sessions
            .insert("work".to_owned(), vec!["s-2".to_owned(), "s-1".to_owned()]);
        prefs
            .pinned_sessions
            .insert("personal".to_owned(), vec!["p-1".to_owned()]);
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains("\"pinned_sessions\""));
        assert!(!json.contains("token"));
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.pinned_sessions, prefs.pinned_sessions);
        let defaulted: Preferences = serde_json::from_str("{}").unwrap();
        assert!(defaulted.pinned_sessions.is_empty());
    }
}
