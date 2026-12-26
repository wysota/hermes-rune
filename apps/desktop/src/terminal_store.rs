//! Saved host terminal tabs, so a relaunch can resume the same shell (HER-322).
//!
//! The file holds the gateway's terminal id for each live tab and the tail of its output, and
//! nothing else: no tickets, no credentials, no command lines. It lives in the Rune config
//! directory, apart from `preferences.json`, and is written with owner-only permissions. Nothing in
//! it is logged. A missing or unreadable file starts with no saved tabs.

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Most output lines kept per tab for the relaunch replay (the original client's default).
pub const REVIVE_LINES: usize = 200;
/// Upper bound on the replay text per tab, in bytes, cut on a character boundary.
pub const REVIVE_MAX_BYTES: usize = 64 * 1024;
const FILE_NAME: &str = "terminals.json";
const FILE_VERSION: u32 = 1;

/// One saved tab. `terminal_id` is the gateway's id; `Debug` hides it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTab {
    pub connection: String,
    pub profile: String,
    pub terminal_id: String,
    #[serde(default)]
    pub revive_text: String,
}

impl fmt::Debug for StoredTab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredTab")
            .field("connection", &self.connection)
            .field("profile", &self.profile)
            .field("terminal_id", &"<set>")
            .field("revive_bytes", &self.revive_text.len())
            .finish()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTerminals {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub tabs: Vec<StoredTab>,
}

/// The saved-tabs file in the config directory, if one can be resolved.
pub fn default_path() -> Option<PathBuf> {
    crate::preferences::config_file(FILE_NAME)
}

/// Reads the saved tabs. A missing, unreadable or malformed file gives an empty list; its
/// contents are never reported.
pub fn load(path: &Path) -> StoredTerminals {
    let Ok(text) = std::fs::read_to_string(path) else {
        return StoredTerminals::default();
    };
    match serde_json::from_str::<StoredTerminals>(&text) {
        Ok(stored) if stored.version == FILE_VERSION || stored.version == 0 => stored,
        _ => StoredTerminals::default(),
    }
}

/// Writes the saved tabs atomically: a temporary file with owner-only permissions, renamed into
/// place. Returns an error without any detail that could contain saved values.
pub fn save(path: &Path, stored: &StoredTerminals) -> std::io::Result<()> {
    let mut stored = stored.clone();
    stored.version = FILE_VERSION;
    let json = serde_json::to_vec_pretty(&stored)
        .map_err(|_| std::io::Error::other("saved terminals could not be encoded"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    {
        let mut file = create_private(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create(path)
}

/// The last [`REVIVE_LINES`] lines of `text`, with the byte cap applied on a character boundary.
/// Lines are joined with CR LF so the replay returns to column 0 on each line.
pub fn revive_text(lines: &[String]) -> String {
    let start = lines.len().saturating_sub(REVIVE_LINES);
    let joined = lines[start..].join("\r\n");
    if joined.len() <= REVIVE_MAX_BYTES {
        return joined;
    }
    let mut cut = joined.len() - REVIVE_MAX_BYTES;
    while !joined.is_char_boundary(cut) {
        cut += 1;
    }
    joined[cut..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hermes-rune-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(FILE_NAME)
    }

    fn sample() -> StoredTerminals {
        StoredTerminals {
            version: 0,
            tabs: vec![StoredTab {
                connection: "local".into(),
                profile: "default".into(),
                terminal_id: "term-secret-42".into(),
                revive_text: "$ ls\r\nfile".into(),
            }],
        }
    }

    #[test]
    fn saved_tabs_round_trip() {
        let path = scratch("round");
        save(&path, &sample()).expect("save");
        let loaded = load(&path);
        assert_eq!(loaded.tabs, sample().tabs);
        assert_eq!(loaded.version, FILE_VERSION);
    }

    #[test]
    fn a_missing_or_malformed_file_starts_empty() {
        let path = scratch("bad");
        assert!(load(&path).tabs.is_empty(), "missing file");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(load(&path).tabs.is_empty(), "malformed file");
        std::fs::write(&path, br#"{"version":99,"tabs":[]}"#).unwrap();
        assert!(load(&path).tabs.is_empty(), "unknown version");
    }

    #[test]
    fn the_terminal_id_never_shows_in_debug_output() {
        let debug = format!("{:?}", sample());
        assert!(!debug.contains("term-secret-42"), "{debug}");
        assert!(debug.contains("<set>"));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch("perm");
        save(&path, &sample()).expect("save");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn revive_text_keeps_the_last_lines_and_the_byte_cap() {
        let lines: Vec<String> = (0..500).map(|n| format!("line {n}")).collect();
        let text = revive_text(&lines);
        assert!(text.starts_with("line 300\r\n"), "{}", &text[..20]);
        assert!(text.ends_with("line 499"));

        let long = vec!["é".repeat(REVIVE_MAX_BYTES)];
        let capped = revive_text(&long);
        assert!(capped.len() <= REVIVE_MAX_BYTES);
        assert!(
            capped.chars().all(|c| c == 'é'),
            "cut on a character boundary"
        );
    }
}
