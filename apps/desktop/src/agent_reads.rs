//! Answers for the gateway's `terminal.read` and `preview.read` requests (HER-296).
//!
//! These read what the user already sees: the active terminal tab's lines and the active file
//! preview's text. Both answer with the same shape the original Hermes Desktop sends, so the agent
//! tools see the same windows. Nothing here changes state, and nothing is asked of the user.

use serde::Serialize;

/// Most characters one `preview.read` returns (the original client's cap).
pub const PREVIEW_READ_MAX_CHARS: usize = 24_000;

/// The window `[from, to)` a read covers, clamped to `total`, and the text inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub from: usize,
    pub to: usize,
    pub total: usize,
}

/// Window over `total` items: `start` defaults to `default_start`, `count` to `default_count`
/// (at least one item). Mirrors the original's clamping so an out-of-range start reads nothing.
pub fn window(
    total: usize,
    start: Option<usize>,
    count: Option<usize>,
    default_start: usize,
    default_count: usize,
) -> Window {
    let from = start.unwrap_or(default_start).min(total);
    let want = count.unwrap_or(default_count).max(1);
    let to = from.max(from.saturating_add(want).min(total));
    Window { from, to, total }
}

/// `preview.read` text window over characters. Counts are characters, not bytes, as the agent
/// expects, and the count is capped at [`PREVIEW_READ_MAX_CHARS`].
pub fn char_window(text: &str, start: Option<usize>, count: Option<usize>) -> (Window, String) {
    let total = text.chars().count();
    let want = count
        .unwrap_or(PREVIEW_READ_MAX_CHARS)
        .clamp(1, PREVIEW_READ_MAX_CHARS);
    let window = window(total, start, Some(want), 0, PREVIEW_READ_MAX_CHARS);
    let slice: String = text
        .chars()
        .skip(window.from)
        .take(window.to - window.from)
        .collect();
    (window, slice)
}

/// Result of `terminal.read`: line indices are absolute (0 = oldest scrollback line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TerminalRead {
    pub total_lines: usize,
    pub start: usize,
    pub end: usize,
    pub viewport_rows: usize,
    pub cursor_row: usize,
    pub text: String,
}

/// Joins the window's lines and drops blank lines at its end (the original does the same).
pub fn terminal_text(lines: &[String]) -> String {
    let mut lines = lines.to_vec();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Result of `preview.read` for a file preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviewRead {
    pub kind: &'static str,
    pub title: String,
    pub path: String,
    pub url: String,
    pub start: usize,
    pub end: usize,
    pub total_chars: usize,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_clamps_start_and_count() {
        assert_eq!(
            window(10, None, None, 4, 3),
            Window {
                from: 4,
                to: 7,
                total: 10
            }
        );
        assert_eq!(
            window(10, Some(50), None, 0, 3),
            Window {
                from: 10,
                to: 10,
                total: 10
            }
        );
        assert_eq!(
            window(10, Some(8), Some(99), 0, 3),
            Window {
                from: 8,
                to: 10,
                total: 10
            }
        );
        assert_eq!(
            window(10, Some(2), Some(0), 0, 3),
            Window {
                from: 2,
                to: 3,
                total: 10
            }
        );
    }

    #[test]
    fn preview_text_counts_characters_and_caps_at_the_limit() {
        let text = "zażółć gęślą jaźń";
        let (window, slice) = char_window(text, Some(7), Some(4));
        assert_eq!(slice, "gęśl");
        assert_eq!((window.from, window.to, window.total), (7, 11, 17));

        let long = "a".repeat(PREVIEW_READ_MAX_CHARS + 500);
        let (window, slice) = char_window(&long, None, Some(usize::MAX));
        assert_eq!(slice.len(), PREVIEW_READ_MAX_CHARS);
        assert_eq!(window.to, PREVIEW_READ_MAX_CHARS);
        assert_eq!(window.total, PREVIEW_READ_MAX_CHARS + 500);
    }

    #[test]
    fn terminal_text_drops_trailing_blank_lines_only() {
        let lines = vec![
            "$ ls".to_owned(),
            String::new(),
            "file".to_owned(),
            "  ".to_owned(),
            String::new(),
        ];
        assert_eq!(terminal_text(&lines), "$ ls\n\nfile");
    }

    #[test]
    fn the_terminal_read_shape_matches_the_original_fields() {
        let read = TerminalRead {
            total_lines: 3,
            start: 0,
            end: 3,
            viewport_rows: 2,
            cursor_row: 2,
            text: "x".to_owned(),
        };
        let json = serde_json::to_value(&read).expect("json");
        for key in [
            "total_lines",
            "start",
            "end",
            "viewport_rows",
            "cursor_row",
            "text",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
    }

    #[test]
    fn a_preview_without_a_note_omits_it() {
        let read = PreviewRead {
            kind: "file",
            title: "a.txt".to_owned(),
            path: "a.txt".to_owned(),
            url: String::new(),
            start: 0,
            end: 1,
            total_chars: 1,
            text: "a".to_owned(),
            note: None,
        };
        let json = serde_json::to_value(&read).expect("json");
        assert!(json.get("note").is_none());
    }
}
