//! Embedded project changelog (`CHANGELOG.md`) parsed into per-version release sections.
//!
//! The same file feeds GitHub release notes and the updater manifest. Embedding it lets the
//! app show what changed in the running version offline, and the updater fetches notes for an
//! available update when the installed binary predates that release.

use std::sync::OnceLock;

pub const CONTENT: &str = include_str!("../../../CHANGELOG.md");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotes {
    pub version: String,
    /// `YYYY-MM-DD` from the section heading, if present.
    pub date: Option<String>,
    /// Markdown body of the section (without the `## [version]` heading).
    pub body: String,
}

fn normalize_version(value: &str) -> &str {
    let trimmed = value.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
}

fn parse_heading(line: &str) -> Option<(&str, Option<&str>)> {
    let rest = line.strip_prefix("## [")?;
    let (version, after) = rest.split_once(']')?;
    if version.trim().is_empty() {
        return None;
    }
    let after = after.trim();
    let date = if after.is_empty() {
        None
    } else {
        let date = after.strip_prefix('-')?.trim();
        let bytes = date.as_bytes();
        let valid = bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes
                .iter()
                .enumerate()
                .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit());
        if !valid {
            return None;
        }
        Some(date)
    };
    Some((version.trim(), date))
}

pub fn parse_releases(text: &str) -> Vec<ReleaseNotes> {
    let lines: Vec<&str> = text.lines().collect();
    let mut releases = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let Some((version, date)) = parse_heading(lines[index]) else {
            index += 1;
            continue;
        };
        let start = index + 1;
        let mut end = start;
        while end < lines.len() && parse_heading(lines[end]).is_none() {
            end += 1;
        }
        let body = lines[start..end].join("\n").trim().to_owned();
        releases.push(ReleaseNotes {
            version: version.to_owned(),
            date: date.map(str::to_owned),
            body,
        });
        index = end;
    }
    releases
}

pub fn releases() -> &'static [ReleaseNotes] {
    static RELEASES: OnceLock<Vec<ReleaseNotes>> = OnceLock::new();
    RELEASES.get_or_init(|| parse_releases(CONTENT))
}

/// Release notes for an exact version (`0.2.0` or `v0.2.0`). The `Unreleased` section is not
/// returned for a version query unless explicitly requested as `Unreleased`.
pub fn release_notes(version: &str) -> Option<ReleaseNotes> {
    let wanted = normalize_version(version);
    releases()
        .iter()
        .find(|release| {
            release.version.eq_ignore_ascii_case(wanted) && !release.body.trim().is_empty()
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_sections_with_dates_and_bodies() {
        let parsed = parse_releases(
            "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- next\n\n## [0.2.0] - 2026-12-24\n\n### Fixed\n\n- bug\n\n## [0.1.0] - 2026-12-22\n\nInitial.\n",
        );
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].version, "Unreleased");
        assert!(parsed[0].date.is_none());
        assert_eq!(parsed[0].body, "### Added\n\n- next");
        assert_eq!(parsed[1].version, "0.2.0");
        assert_eq!(parsed[1].date.as_deref(), Some("2026-12-24"));
        assert_eq!(parsed[1].body, "### Fixed\n\n- bug");
        assert_eq!(parsed[2].version, "0.1.0");
    }

    #[test]
    fn embedded_changelog_has_notes_for_the_running_version() {
        let notes = release_notes(crate::updater::VERSION)
            .expect("CHANGELOG.md must contain a dated section for the crate version");
        assert!(
            notes.date.is_some(),
            "release section for {} needs a YYYY-MM-DD date",
            crate::updater::VERSION
        );
        assert!(!notes.body.trim().is_empty());
        assert!(notes.body.contains("Added"));
        assert!(release_notes("v0.1.0").is_some());
        assert!(release_notes("999.0.0").is_none());
    }
}
