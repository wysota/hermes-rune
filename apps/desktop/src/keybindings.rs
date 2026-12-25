//! Configurable global shortcuts: action catalog, chord parsing/validation and event matching.

use rune::{Key, KeyEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeybindingAction {
    NewChat,
    TranscriptSearch,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Reconnect,
    CommandPalette,
}

impl KeybindingAction {
    pub const ALL: [Self; 7] = [
        Self::NewChat,
        Self::TranscriptSearch,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::Reconnect,
        Self::CommandPalette,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::NewChat => "new_chat",
            Self::TranscriptSearch => "transcript_search",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ZoomReset => "zoom_reset",
            Self::Reconnect => "reconnect",
            Self::CommandPalette => "command_palette",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::NewChat => "New chat",
            Self::TranscriptSearch => "Search transcript",
            Self::ZoomIn => "Zoom in",
            Self::ZoomOut => "Zoom out",
            Self::ZoomReset => "Reset zoom",
            Self::Reconnect => "Reconnect gateway",
            Self::CommandPalette => "Command palette",
        }
    }

    pub fn default_chord(self) -> &'static str {
        match self {
            Self::NewChat => "cmd+n",
            Self::TranscriptSearch => "ctrl+f",
            Self::ZoomIn => "cmd+=",
            Self::ZoomOut => "cmd+-",
            Self::ZoomReset => "cmd+0",
            Self::Reconnect => "cmd+r",
            Self::CommandPalette => "ctrl+p",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }
}

/// Normalized shortcut chord. `primary` covers the platform Cmd/Ctrl shortcut modifier; `logo`
/// covers Super/Windows explicitly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord {
    pub primary: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
    pub key: String,
}

impl KeyChord {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("Enter a shortcut like `cmd+shift+k`.".to_owned());
        }
        let mut chord = Self {
            primary: false,
            alt: false,
            shift: false,
            logo: false,
            key: String::new(),
        };
        let (modifiers_part, key_raw) = if let Some(prefix) = raw.strip_suffix("++") {
            (Some(prefix), "+")
        } else {
            let Some((prefix, key)) = raw.rsplit_once('+') else {
                return Err("Enter a shortcut like `cmd+shift+k`.".to_owned());
            };
            (Some(prefix), key.trim())
        };
        let mut key_token: Option<String> = None;
        if !key_raw.is_empty() && !is_modifier(&key_raw.to_ascii_lowercase()) {
            key_token = Some(normalize_key_token(&key_raw.to_ascii_lowercase())?);
        }
        let modifiers: Vec<&str> = modifiers_part
            .unwrap_or("")
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();
        if modifiers.is_empty() && key_token.is_none() {
            return Err("Enter a shortcut like `cmd+shift+k`.".to_owned());
        }
        for raw_part in modifiers {
            let part = raw_part.to_ascii_lowercase();
            match part.as_str() {
                "cmd" | "command" | "primary" | "ctrl" | "control" => {
                    if chord.primary {
                        return Err("Shortcut repeats its primary modifier.".to_owned());
                    }
                    chord.primary = true;
                }
                "alt" | "option" | "opt" => {
                    if chord.alt {
                        return Err("Shortcut repeats Alt.".to_owned());
                    }
                    chord.alt = true;
                }
                "shift" => {
                    if chord.shift {
                        return Err("Shortcut repeats Shift.".to_owned());
                    }
                    chord.shift = true;
                }
                "logo" | "super" | "win" => {
                    if chord.logo {
                        return Err("Shortcut repeats Super/Logo.".to_owned());
                    }
                    chord.logo = true;
                }
                other => {
                    return Err(format!(
                        "Unknown modifier `{other}`; use cmd, ctrl, alt, shift or super."
                    ));
                }
            }
        }
        let Some(key) = key_token else {
            return Err("Shortcut needs a non-modifier key at the end.".to_owned());
        };
        if !chord.primary && !chord.alt && !chord.shift && !chord.logo {
            return Err("Shortcut needs a modifier (cmd, ctrl, alt, shift or super).".to_owned());
        }
        chord.key = key;
        Ok(chord)
    }

    pub fn canonical(&self) -> String {
        let mut parts = Vec::new();
        if self.primary {
            parts.push("cmd");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.logo {
            parts.push("logo");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    pub fn matches_event(&self, event: &KeyEvent) -> bool {
        let Some((key, from_plus)) = event_key_token(&event.key) else {
            return false;
        };
        if key != self.key {
            return false;
        }
        let primary = event.mods.cmd || event.mods.ctrl;
        if self.primary != primary || self.alt != event.mods.alt {
            return false;
        }
        let logo_ok = if self.logo {
            event.mods.logo
        } else {
            !event.mods.logo || self.primary
        };
        if !logo_ok {
            return false;
        }
        if self.key == "=" && from_plus {
            true
        } else {
            event.mods.shift == self.shift
        }
    }
}

/// Canonical chord string for a captured KeyEvent (for live shortcut recording). Returns `None`
/// when the event carries no supported non-modifier key.
pub fn chord_from_event(event: &KeyEvent) -> Option<String> {
    let (key, from_plus) = event_key_token(&event.key)?;
    let primary = event.mods.cmd || event.mods.ctrl;
    let alt = event.mods.alt;
    let shift = if key == "=" && from_plus {
        false
    } else {
        event.mods.shift
    };
    let logo = event.mods.logo && !primary;
    if !primary && !alt && !shift && !logo {
        return None;
    }
    Some(
        KeyChord {
            primary,
            alt,
            shift,
            logo,
            key,
        }
        .canonical(),
    )
}

fn is_modifier(part: &str) -> bool {
    matches!(
        part,
        "cmd"
            | "command"
            | "primary"
            | "ctrl"
            | "control"
            | "alt"
            | "option"
            | "opt"
            | "shift"
            | "logo"
            | "super"
            | "win"
    )
}

fn normalize_key_token(raw: &str) -> Result<String, String> {
    if raw == "+" {
        return Ok("=".to_owned());
    }
    if raw.chars().count() == 1 {
        return Ok(raw.to_owned());
    }
    if let Some(rest) = raw.strip_prefix('f')
        && let Ok(number) = rest.parse::<u8>()
        && (1..=24).contains(&number)
    {
        return Ok(format!("f{number}"));
    }
    if matches!(
        raw,
        "escape" | "enter" | "tab" | "space" | "backspace" | "delete" | "home" | "end"
    ) {
        return Ok(raw.to_owned());
    }
    Err(format!("Unsupported shortcut key `{raw}`."))
}

fn event_key_token(key: &Key) -> Option<(String, bool)> {
    match key {
        Key::Command(character) => {
            let mut ch = character.to_ascii_lowercase();
            let from_plus = ch == '+';
            if from_plus {
                ch = '=';
            }
            Some((ch.to_string(), from_plus))
        }
        Key::Text(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let mut token = trimmed.to_ascii_lowercase();
            let from_plus = token == "+";
            if from_plus {
                token = "=".to_owned();
            }
            if token == " " {
                token = "space".to_owned();
            }
            Some((token, from_plus))
        }
        Key::Function(number) => Some((format!("f{number}"), false)),
        Key::Escape => Some(("escape".to_owned(), false)),
        Key::Enter => Some(("enter".to_owned(), false)),
        Key::Tab => Some(("tab".to_owned(), false)),
        Key::Backspace => Some(("backspace".to_owned(), false)),
        Key::Delete => Some(("delete".to_owned(), false)),
        Key::Home => Some(("home".to_owned(), false)),
        Key::End => Some(("end".to_owned(), false)),
        _ => None,
    }
}

/// Default map of action id -> canonical chord id used by State and preferences.
pub fn default_bindings() -> std::collections::BTreeMap<String, String> {
    KeybindingAction::ALL
        .into_iter()
        .map(|action| {
            let canonical = KeyChord::parse(action.default_chord())
                .map(|chord| chord.canonical())
                .unwrap_or_else(|_| action.default_chord().to_owned());
            (action.id().to_owned(), canonical)
        })
        .collect()
}

/// Validate and insert one rebinding, rejecting conflicts with other actions.
pub fn rebind(
    bindings: &mut std::collections::BTreeMap<String, String>,
    action: KeybindingAction,
    raw: &str,
) -> Result<String, String> {
    let chord = KeyChord::parse(raw)?;
    let canonical = chord.canonical();
    if let Some((other, _)) = bindings
        .iter()
        .find(|(id, value)| id.as_str() != action.id() && *value == &canonical)
        && let Some(other) = KeybindingAction::from_id(other)
    {
        return Err(format!(
            "Shortcut `{canonical}` is already assigned to {}.",
            other.title()
        ));
    }
    bindings.insert(action.id().to_owned(), canonical.clone());
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Key, KeyEvent, Mods};

    #[test]
    fn chords_normalize_modifiers_and_key_tokens() {
        assert_eq!(
            KeyChord::parse("Cmd + Shift + K").unwrap().canonical(),
            "cmd+shift+k"
        );
        assert_eq!(KeyChord::parse("ctrl+f").unwrap().canonical(), "cmd+f");
        assert_eq!(KeyChord::parse("super+f5").unwrap().canonical(), "logo+f5");
        assert_eq!(KeyChord::parse("alt++").unwrap().canonical(), "alt+=");
        assert!(KeyChord::parse("").is_err());
        assert!(KeyChord::parse("k").is_err());
        assert!(KeyChord::parse("cmd+").is_err());
        assert!(KeyChord::parse("cmd+k+j").is_err());
        assert!(KeyChord::parse("cmd+cmd+k").is_err());
        assert!(KeyChord::parse("mod+k").is_err());
    }

    #[test]
    fn rebinding_rejects_conflicts_and_returns_canonical_chord() {
        let mut bindings = default_bindings();
        let error = rebind(&mut bindings, KeybindingAction::NewChat, "cmd+r").unwrap_err();
        assert!(error.contains("Reconnect gateway"), "{error}");
        let chord = rebind(&mut bindings, KeybindingAction::NewChat, "cmd+shift+n").unwrap();
        assert_eq!(chord, "cmd+shift+n");
        assert_eq!(bindings["new_chat"], "cmd+shift+n");
        assert_eq!(bindings["reconnect"], "cmd+r");
    }

    #[test]
    fn events_match_canonical_chords_including_plus_text() {
        let command = KeyChord::parse("cmd+n").unwrap();
        assert!(command.matches_event(&KeyEvent {
            key: Key::Command('n'),
            mods: Mods::CMD,
        }));
        assert!(!command.matches_event(&KeyEvent {
            key: Key::Command('m'),
            mods: Mods::CMD,
        }));
        let zoom = KeyChord::parse("cmd+=").unwrap();
        assert!(zoom.matches_event(&KeyEvent {
            key: Key::Text("+".to_owned()),
            mods: Mods::CMD | Mods::SHIFT,
        }));
        assert!(zoom.matches_event(&KeyEvent {
            key: Key::Command('='),
            mods: Mods::CMD,
        }));
        let search = KeyChord::parse("ctrl+f").unwrap();
        assert!(search.matches_event(&KeyEvent {
            key: Key::Text("f".to_owned()),
            mods: Mods::CTRL,
        }));
    }
    #[test]
    fn conflicts_normalize_cross_platform_modifiers_and_capture_events() {
        let mut bindings = default_bindings();
        // cmd/ctrl/primary mean the same platform-primary modifier, so they conflict.
        let error = rebind(&mut bindings, KeybindingAction::NewChat, "ctrl+r").unwrap_err();
        assert!(error.contains("Reconnect gateway"), "{error}");
        assert!(rebind(&mut bindings, KeybindingAction::NewChat, "primary+r").is_err());
        // Super/logo stays distinct from the primary modifier.
        assert_eq!(
            rebind(&mut bindings, KeybindingAction::NewChat, "super+shift+n").unwrap(),
            "shift+logo+n"
        );
        assert_eq!(
            chord_from_event(&KeyEvent {
                key: Key::Command('k'),
                mods: Mods::CMD | Mods::SHIFT,
            })
            .as_deref(),
            Some("cmd+shift+k")
        );
        assert_eq!(
            chord_from_event(&KeyEvent {
                key: Key::Text("+".to_owned()),
                mods: Mods::CMD | Mods::SHIFT,
            })
            .as_deref(),
            Some("cmd+=")
        );
        assert_eq!(
            chord_from_event(&KeyEvent {
                key: Key::Text("k".to_owned()),
                mods: Mods::NONE,
            }),
            None
        );
    }
}
