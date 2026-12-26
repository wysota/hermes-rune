//! Command palette model: categories, items, safe command effects and deterministic fuzzy scoring.
//!
//! Items contain only non-secret metadata (titles, descriptions, keywords, shortcut hints and safe
//! static/dynamic ids). Recent-action ids persisted to preferences are restricted to static command
//! ids, never session ids, profile names, connection URLs or credentials.

use crate::state::SettingsSection;

pub fn settings_section_meta(
    section: SettingsSection,
) -> (&'static str, &'static str, &'static str) {
    match section {
        SettingsSection::Preferences => (
            "preferences",
            "Preferences",
            "preferences general appearance theme light dark system agent actions preview separate inline tool autopredict ghost suggestion composer history",
        ),
        SettingsSection::Connection => (
            "connection",
            "Connection",
            "connection host profile bot sessions refresh gateway saved",
        ),
        SettingsSection::Models => (
            "models",
            "Models",
            "models model preference reasoning effort fast reset clear",
        ),
        SettingsSection::Updates => (
            "updates",
            "Updates",
            "updates update version check automatic restart release github changelog what's new",
        ),
        SettingsSection::Privacy => (
            "privacy",
            "Privacy & data",
            "privacy data cache media reset preferences file secrets tokens",
        ),
        SettingsSection::KeybindingsNotifications => (
            "keybindings",
            "Keybindings & notifications",
            "keybindings keyboard shortcuts sound notifications alerts",
        ),
        SettingsSection::LanguageBackup => (
            "language",
            "Language & backup",
            "language locale polish english backup vault export encrypted",
        ),
        SettingsSection::PluginsBilling => (
            "plugins_billing",
            "Plugins & billing",
            "plugins billing usage alerts subscriptions system",
        ),
        SettingsSection::Operations => (
            "operations",
            "Operations",
            "operations cron schedule usage billing logs maintenance capabilities messaging webhooks inbox starmap modules",
        ),
        SettingsSection::Billing => (
            "billing",
            "Billing & usage",
            "billing usage tokens cost subscription credits plan invoice",
        ),
        SettingsSection::System => (
            "system",
            "System",
            "system gateway runtime capabilities version logs status diagnostics",
        ),
    }
}

pub const SETTINGS_SECTIONS: [SettingsSection; 11] = [
    SettingsSection::Preferences,
    SettingsSection::Connection,
    SettingsSection::Models,
    SettingsSection::Updates,
    SettingsSection::Privacy,
    SettingsSection::KeybindingsNotifications,
    SettingsSection::LanguageBackup,
    SettingsSection::PluginsBilling,
    SettingsSection::Operations,
    SettingsSection::Billing,
    SettingsSection::System,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PaletteCategory {
    Recent,
    Chat,
    Navigation,
    Settings,
    View,
    Connection,
    Sessions,
    Projects,
    Profiles,
    Connections,
}

impl PaletteCategory {
    pub fn id(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Chat => "chat",
            Self::Navigation => "navigation",
            Self::Settings => "settings",
            Self::View => "view",
            Self::Connection => "connection",
            Self::Sessions => "sessions",
            Self::Projects => "projects",
            Self::Profiles => "profiles",
            Self::Connections => "connections",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Chat => "Chat",
            Self::Navigation => "Navigation",
            Self::Settings => "Settings",
            Self::View => "View",
            Self::Connection => "Connection",
            Self::Sessions => "Sessions",
            Self::Projects => "Projects",
            Self::Profiles => "Profiles",
            Self::Connections => "Connections",
        }
    }

    pub fn sort_order(self) -> u8 {
        match self {
            Self::Recent => 0,
            Self::Chat => 1,
            Self::Navigation => 2,
            Self::Settings => 3,
            Self::View => 4,
            Self::Connection => 5,
            Self::Sessions => 6,
            Self::Projects => 7,
            Self::Profiles => 8,
            Self::Connections => 9,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteCommand {
    NewChat,
    ToggleLeftSidebar,
    ToggleRightSidebar,
    TranscriptSearch,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ReconnectGateway,
    ToggleTheme,
    OpenModelPicker,
    OpenSettings(SettingsSection),
    OpenSession(String),
    RenameSelectedSession,
    BranchSelectedSession,
    ArchiveSelectedSession,
    ExportSelectedSession,
    CopySelectedSessionId,
    DeleteSelectedSession,
    OpenProject(String),
    SwitchProfile(String),
    SwitchConnection(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub category: PaletteCategory,
    pub keywords: Vec<String>,
    pub shortcut: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub destructive: bool,
    pub command: PaletteCommand,
}

impl PaletteItem {
    pub fn enabled(
        id: impl Into<String>,
        title: impl Into<String>,
        category: PaletteCategory,
        command: PaletteCommand,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: String::new(),
            category,
            keywords: Vec::new(),
            shortcut: None,
            enabled: true,
            disabled_reason: None,
            destructive: false,
            command,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn keywords<I, S>(mut self, keywords: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    pub fn shortcut(mut self, shortcut: Option<String>) -> Self {
        self.shortcut = shortcut;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub fn disabled(mut self, reason: impl Into<String>) -> Self {
        self.enabled = false;
        self.disabled_reason = Some(reason.into());
        self
    }

    pub fn into_disabled_if(self, condition: bool, reason: impl Into<String>) -> Self {
        if condition {
            self.disabled(reason)
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteEffect {
    None,
    CopyText(String),
    ExportSelectedSession,
    Focus(String),
}

/// Lowercase text and strip Polish diacritics for stable ASCII-friendly matching.
pub fn normalize_search_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for character in raw.chars() {
        let folded = match character.to_lowercase().next().unwrap_or(character) {
            'ą' => 'a',
            'ć' => 'c',
            'ę' => 'e',
            'ł' => 'l',
            'ń' => 'n',
            'ó' => 'o',
            'ś' => 's',
            'ź' | 'ż' => 'z',
            other => other,
        };
        if folded.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(folded);
    }
    out
}

fn token_score(token: &str, title: &str, description: &str, keywords: &[String]) -> Option<i32> {
    if title == token {
        return Some(1200);
    }
    if title.starts_with(token) {
        return Some(1000 - title.len().min(100) as i32);
    }
    if let Some(index) = title.find(token) {
        if index == 0 || title[..index].ends_with(' ') {
            return Some(800 - index.min(100) as i32);
        }
        return Some(650 - index.min(100) as i32);
    }
    for keyword in keywords {
        if keyword == token {
            return Some(600);
        }
        if keyword.starts_with(token) {
            return Some(520 - keyword.len().min(100) as i32);
        }
        if keyword.contains(token) {
            return Some(420);
        }
    }
    if description.contains(token) {
        return Some(260);
    }
    // Ordered subsequence fallback for typo-ish compact queries ("ncht" → "New chat").
    let mut chars = token.chars().peekable();
    for candidate in title.chars() {
        if chars.peek() == Some(&candidate) {
            chars.next();
            if chars.peek().is_none() {
                return Some(120);
            }
        }
    }
    None
}

/// Deterministic fuzzy score: all query tokens must match title/description/keywords; higher is
/// better. Returns `None` for a non-match. Empty query matches everything with score 0.
pub fn fuzzy_score(query: &str, item: &PaletteItem) -> Option<i32> {
    let query = normalize_search_text(query);
    if query.is_empty() {
        return Some(0);
    }
    let title = normalize_search_text(&item.title);
    let description = normalize_search_text(&item.description);
    let keywords: Vec<String> = item
        .keywords
        .iter()
        .map(|keyword| normalize_search_text(keyword))
        .filter(|keyword| !keyword.is_empty())
        .collect();
    let mut total = 0;
    for token in query.split(' ').filter(|token| !token.is_empty()) {
        total += token_score(token, &title, &description, &keywords)?;
    }
    if title.contains(&query) {
        total += 180;
    }
    Some(total)
}

pub fn sort_palette_items(items: &mut [PaletteItem], scores: &[(String, i32)]) {
    let score_of = |id: &str| {
        scores
            .iter()
            .find(|(candidate, _)| candidate == id)
            .map(|(_, score)| *score)
            .unwrap_or(0)
    };
    items.sort_by(|left, right| {
        score_of(&right.id)
            .cmp(&score_of(&left.id))
            .then_with(|| left.enabled.cmp(&right.enabled).reverse())
            .then_with(|| left.category.sort_order().cmp(&right.category.sort_order()))
            .then_with(|| {
                normalize_search_text(&left.title).cmp(&normalize_search_text(&right.title))
            })
            .then_with(|| left.id.cmp(&right.id))
    });
}

/// Static-only recent ids are safe to persist: no session/profile/connection identifiers.
pub fn is_recent_safe_id(id: &str) -> bool {
    id.starts_with("cmd.") || id.starts_with("settings.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, title: &str, category: PaletteCategory, keywords: &[&str]) -> PaletteItem {
        PaletteItem::enabled(id, title, category, PaletteCommand::NewChat)
            .description("description text")
            .keywords(keywords.iter().copied())
    }

    #[test]
    fn normalization_and_fuzzy_ranking_are_deterministic_for_polish_and_english() {
        assert_eq!(
            normalize_search_text("  ZaŻółć Gęślą Jaźń  "),
            "zazolc gesla jazn"
        );
        let settings = item(
            "settings.connection",
            "Settings: Connection",
            PaletteCategory::Settings,
            &["połączenie", "gateway"],
        );
        let session = item(
            "session.open:s-1",
            "Deploy Łódź",
            PaletteCategory::Sessions,
            &["sesja", "wdrożenie"],
        );
        let zoom = item(
            "cmd.zoom_in",
            "Zoom in",
            PaletteCategory::View,
            &["powiększ"],
        );
        assert!(fuzzy_score("lodz", &session).is_some());
        assert!(fuzzy_score("polaczenie", &settings).is_some());
        assert!(fuzzy_score("powieksz", &zoom).is_some());
        assert!(fuzzy_score("zzzz", &session).is_none());
        let mut items = vec![zoom.clone(), session.clone(), settings.clone()];
        let scores: Vec<(String, i32)> = items
            .iter()
            .map(|item| {
                (
                    item.id.clone(),
                    fuzzy_score("deploy lodz", item).unwrap_or(0),
                )
            })
            .collect();
        sort_palette_items(&mut items, &scores);
        assert_eq!(items[0].id, "session.open:s-1");
        // Stable across repeated sorts with identical scores.
        let again = {
            let mut copy = items.clone();
            let scores: Vec<(String, i32)> = copy
                .iter()
                .map(|item| (item.id.clone(), fuzzy_score("settings", item).unwrap_or(0)))
                .collect();
            sort_palette_items(&mut copy, &scores);
            copy.into_iter().map(|item| item.id).collect::<Vec<_>>()
        };
        let mut copy = items;
        let scores: Vec<(String, i32)> = copy
            .iter()
            .map(|item| (item.id.clone(), fuzzy_score("settings", item).unwrap_or(0)))
            .collect();
        sort_palette_items(&mut copy, &scores);
        assert_eq!(
            copy.into_iter().map(|item| item.id).collect::<Vec<_>>(),
            again
        );
    }

    #[test]
    fn recent_ids_are_restricted_to_static_safe_commands() {
        assert!(is_recent_safe_id("cmd.new_chat"));
        assert!(is_recent_safe_id("settings.connection"));
        assert!(!is_recent_safe_id("session.open:s-1"));
        assert!(!is_recent_safe_id("profile.switch:work"));
        assert!(!is_recent_safe_id("connection.switch:office"));
    }
}
