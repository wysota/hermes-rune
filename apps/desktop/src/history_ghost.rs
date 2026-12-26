//! Composer history autopredict: pure suggestion matching and layout checks for the inline ghost.

use rune::TextStyle;

/// Composer field text style; the ghost mirrors it so wrapped glyph positions line up with the
/// editable draft.
pub(crate) const COMPOSER_TEXT: TextStyle = TextStyle::new(14.0, 400.0).lh(21.5);
/// Horizontal composer text-field padding in logical points.
pub(crate) const COMPOSER_PAD_X: f32 = 8.0;
/// Vertical composer text-field padding in logical points.
pub(crate) const COMPOSER_PAD_Y: f32 = 7.0;

/// The CLI's history auto-suggest: the draft's last line, when not blank, is matched against
/// every line of every entry, newest entries first and each entry's last line first; the first
/// longer candidate starting with that line supplies the rest as the ghost suffix.
pub fn suggest_from_history(draft: &str, entries: &[String]) -> Option<String> {
    let line = draft.rsplit('\n').next().unwrap_or("");
    if line.trim().is_empty() {
        return None;
    }
    for entry in entries {
        for candidate in entry.lines().rev() {
            if candidate.len() > line.len() && candidate.starts_with(line) {
                return Some(candidate[line.len()..].to_owned());
            }
        }
    }
    None
}

/// Whether the suffix can be painted after the caret on its current visual line without the
/// field wrapping it onto a new line. The overlay mirrors the whole draft plus suffix; if the
/// suffix would wrap, it must not be shown or accepted.
///
/// Vertical scrolling is not a reason to hide the ghost (HER-290): the overlay takes the field's
/// scroll offset and is clipped to the field, so it stays on the caret line as the field scrolls.
pub(crate) fn ghost_fits_on_caret_line(draft: &str, suffix: &str, field_width: f32) -> bool {
    if suffix.is_empty() || !field_width.is_finite() {
        return false;
    }
    let content_width = field_width - 2.0 * COMPOSER_PAD_X;
    if content_width <= 1.0 {
        return false;
    }
    let draft_lines = rune::text::measure_line_metrics(draft, COMPOSER_TEXT, Some(content_width));
    if draft_lines.is_empty() {
        return false;
    }
    let full = format!("{draft}{suffix}");
    let full_lines = rune::text::measure_line_metrics(&full, COMPOSER_TEXT, Some(content_width));
    if full_lines.len() != draft_lines.len() {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|entry| (*entry).to_owned()).collect()
    }

    #[test]
    fn suggests_the_rest_of_the_newest_matching_entry() {
        let entries = history(&[
            "Explain the approval bridge",
            "Explain the approval bridge and retries",
            "Summarize today's sessions",
        ]);
        assert_eq!(
            suggest_from_history("Explain the a", &entries).as_deref(),
            Some("pproval bridge")
        );
        // An exact match is not a suggestion; the first longer candidate wins.
        assert_eq!(
            suggest_from_history("Explain the approval bridge", &entries).as_deref(),
            Some(" and retries")
        );
        // Later entries only win when the newer ones do not extend the typed line.
        assert_eq!(
            suggest_from_history("Summarize", &entries).as_deref(),
            Some(" today's sessions")
        );
    }

    #[test]
    fn matches_multiline_entries_from_their_last_line_first() {
        let entries = history(&["first line\nsecond line\nthird line", "older"]);
        assert_eq!(
            suggest_from_history("first line\nsec", &entries).as_deref(),
            Some("ond line")
        );
        assert_eq!(
            suggest_from_history("first line\nsecond line\nth", &entries).as_deref(),
            Some("ird line")
        );
        assert_eq!(
            suggest_from_history("third line\nsec", &entries).as_deref(),
            Some("ond line")
        );
        assert_eq!(
            suggest_from_history("first line\nsec", &entries).as_deref(),
            Some("ond line")
        );
        assert_eq!(
            suggest_from_history("third", &entries).as_deref(),
            Some(" line")
        );
        assert_eq!(
            suggest_from_history("first line\nsecond line\nthird line\nold", &entries).as_deref(),
            Some("er")
        );
    }

    #[test]
    fn blank_lines_and_blank_drafts_never_suggest() {
        let entries = history(&["   ", "Explain the approval bridge"]);
        assert_eq!(suggest_from_history("", &entries), None);
        assert_eq!(suggest_from_history("   ", &entries), None);
        assert_eq!(suggest_from_history("Explain\n   ", &entries), None);
        assert_eq!(suggest_from_history("Explain\n\t", &entries), None);
        assert_eq!(
            suggest_from_history("Explain the", &entries).as_deref(),
            Some(" approval bridge")
        );
    }

    #[test]
    fn matching_uses_exact_text_and_unicode_boundaries() {
        let entries = history(&["日本語のプロンプト", "emoji 🦀 crab", "plain"]);
        assert_eq!(
            suggest_from_history("日本", &entries).as_deref(),
            Some("語のプロンプト")
        );
        assert_eq!(
            suggest_from_history("emoji 🦀", &entries).as_deref(),
            Some(" crab")
        );
        assert_eq!(suggest_from_history("🦀", &entries), None);
        assert_eq!(
            suggest_from_history("日", &entries).as_deref(),
            Some("本語のプロンプト")
        );
        assert_eq!(suggest_from_history("plain", &entries), None);
        assert_eq!(suggest_from_history("pla", &entries).as_deref(), Some("in"));
    }

    #[test]
    fn no_match_returns_none() {
        let entries = history(&["one", "two"]);
        assert_eq!(suggest_from_history("three", &entries), None);
        assert_eq!(suggest_from_history("x", &[]), None);
        assert_eq!(suggest_from_history("on", &entries).as_deref(), Some("e"));
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::*;

    #[test]
    fn a_scrolled_field_keeps_the_ghost_while_the_suffix_stays_on_the_caret_line() {
        // Twenty lines overflow the field's 44 pt height, so the field scrolls; the ghost still
        // fits because the suffix does not wrap onto a new line (HER-290).
        let draft = (1..=20)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\nExplain the";
        assert!(ghost_fits_on_caret_line(&draft, " approval bridge", 798.0));
    }

    #[test]
    fn a_suffix_that_wraps_or_an_empty_suffix_or_no_width_is_refused() {
        assert!(!ghost_fits_on_caret_line(
            "Explain the",
            " approval bridge and retries",
            120.0
        ));
        assert!(!ghost_fits_on_caret_line("Explain the", "", 798.0));
        assert!(!ghost_fits_on_caret_line("Explain the", " approval", 0.0));
    }
}
