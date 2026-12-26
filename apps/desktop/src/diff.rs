//! Pure unified-diff parser for the right-sidebar checkpoint/session diff viewer.
//!
//! The parser keeps only bounded display rows so a very large gateway diff cannot build an
//! unbounded widget tree on the UI thread. Raw diff text is never executed, interpreted as markup
//! or persisted; it is only classified into header/hunk/added/removed/context rows.

/// Lines shown before "Show more": the first batch. Larger diffs show a truncation notice.
pub const DIFF_MAX_RENDER_LINES: usize = 320;
/// Safety cap for "Show more" (HER-269): no diff shows more lines than this, so the UI tree stays bounded.
pub const DIFF_HARD_MAX_LINES: usize = 1280;
/// Maximum characters kept from one diff line; the rest is elided.
pub const DIFF_MAX_LINE_CHARS: usize = 400;
const DIFF_MAX_PATH_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    FileHeader,
    HunkHeader,
    Added,
    Removed,
    Context,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
    pub clipped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiffFile {
    pub path: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedDiff {
    pub files: Vec<DiffFile>,
    pub shown_lines: usize,
    pub added: usize,
    pub removed: usize,
    pub truncated_lines: bool,
    pub clipped_lines: usize,
    /// The line budget this parse used; the truncation notice names it.
    pub line_limit: usize,
}

impl ParsedDiff {
    pub fn is_empty(&self) -> bool {
        self.shown_lines == 0
    }

    /// One readable notice for the viewer when lines/characters were cut for display.
    pub fn truncation_note(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.truncated_lines {
            if self.line_limit >= DIFF_HARD_MAX_LINES {
                parts.push(format!(
                    "showing the first {} lines, the safety limit",
                    self.line_limit
                ));
            } else {
                parts.push(format!("showing the first {} lines", self.line_limit));
            }
        }
        if self.clipped_lines > 0 {
            parts.push(format!(
                "{} long line{} shortened to {} characters",
                self.clipped_lines,
                if self.clipped_lines == 1 { "" } else { "s" },
                DIFF_MAX_LINE_CHARS
            ));
        }
        if parts.is_empty() {
            None
        } else {
            let mut note = String::from("Diff truncated for display: ");
            note.push_str(&parts.join("; "));
            note.push('.');
            Some(note)
        }
    }
}

fn clip_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.chars().count() <= DIFF_MAX_PATH_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(DIFF_MAX_PATH_CHARS).collect();
    out.push('…');
    out
}

fn header_path(line: &str, prefix: &str) -> Option<String> {
    let rest = line.strip_prefix(prefix)?.trim();
    let path = rest.split('\t').next().unwrap_or(rest).trim();
    if path.is_empty() || path == "/dev/null" {
        return None;
    }
    let path = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path);
    Some(clip_path(path))
}

fn git_header_path(line: &str) -> Option<String> {
    let rest = line.strip_prefix("diff --git ")?.trim();
    if let Some((_, new_path)) = rest.rsplit_once(" b/") {
        let path = new_path.split('\t').next().unwrap_or(new_path).trim();
        if !path.is_empty() {
            return Some(clip_path(path));
        }
    }
    let last = rest.split_whitespace().last()?;
    let path = last.strip_prefix("b/").unwrap_or(last);
    if path.is_empty() {
        None
    } else {
        Some(clip_path(path))
    }
}

fn range_count(spec: &str) -> usize {
    spec.split(',')
        .nth(1)
        .and_then(|count| count.parse::<usize>().ok())
        .unwrap_or(1)
}

fn hunk_counts(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@")?.trim_start();
    let header = rest.split("@@").next().unwrap_or(rest);
    let mut old = None;
    let mut new = None;
    for part in header.split_whitespace() {
        if let Some(spec) = part.strip_prefix('-') {
            old = Some(range_count(spec));
        } else if let Some(spec) = part.strip_prefix('+') {
            new = Some(range_count(spec));
        }
    }
    Some((old?, new?))
}

fn clip_line(raw: &str) -> (String, bool) {
    let mut chars = raw.chars();
    let mut out = String::new();
    for _ in 0..DIFF_MAX_LINE_CHARS {
        match chars.next() {
            Some(ch) => out.push(ch),
            None => return (out, false),
        }
    }
    if chars.next().is_some() {
        out.push('…');
        (out, true)
    } else {
        (out, false)
    }
}

fn push_file(files: &mut Vec<DiffFile>, current: &mut Option<DiffFile>) {
    if let Some(file) = current.take()
        && !file.lines.is_empty()
    {
        files.push(file);
    }
}

/// Parse unified diff text into bounded display rows (first batch: [`DIFF_MAX_RENDER_LINES`]). Supports standard `diff --git` sections,
/// bare `---`/`+++` patches, multiple files, binary/meta lines and malformed hunk counts.
/// Test helper: the first batch, as the viewer shows it before "Show more".
#[cfg(test)]
fn parse_unified_diff(raw: &str) -> ParsedDiff {
    parse_unified_diff_limited(raw, DIFF_MAX_RENDER_LINES)
}

/// The line budget after one more "Show more": another batch, never above [`DIFF_HARD_MAX_LINES`].
pub fn next_line_limit(current: usize) -> usize {
    current
        .saturating_add(DIFF_MAX_RENDER_LINES)
        .min(DIFF_HARD_MAX_LINES)
}

/// True when "Show more" would reveal lines: the diff was cut and the safety cap is not reached yet.
pub fn can_show_more_lines(parsed: &ParsedDiff) -> bool {
    parsed.truncated_lines && parsed.line_limit < DIFF_HARD_MAX_LINES
}

/// Like [`parse_unified_diff`], but keeps at most `max_lines` input lines (clamped to
/// [`DIFF_HARD_MAX_LINES`]), so the viewer can show more in batches (HER-269).
pub fn parse_unified_diff_limited(raw: &str, max_lines: usize) -> ParsedDiff {
    let max_lines = max_lines.clamp(1, DIFF_HARD_MAX_LINES);
    let mut parsed = ParsedDiff {
        line_limit: max_lines,
        ..ParsedDiff::default()
    };
    if raw.trim().is_empty() {
        return parsed;
    }
    let mut current: Option<DiffFile> = None;
    let mut current_from_git_header = false;
    let mut hunk_seen = false;
    let mut old_remaining = 0usize;
    let mut new_remaining = 0usize;

    for (index, line) in raw.lines().enumerate() {
        if index >= max_lines {
            parsed.truncated_lines = true;
            break;
        }
        let mut kind = DiffLineKind::Meta;
        let mut hunk_line = false;

        if old_remaining > 0 || new_remaining > 0 {
            match line.chars().next() {
                Some('+') if new_remaining > 0 => {
                    new_remaining -= 1;
                    kind = DiffLineKind::Added;
                    hunk_line = true;
                }
                Some('-') if old_remaining > 0 => {
                    old_remaining -= 1;
                    kind = DiffLineKind::Removed;
                    hunk_line = true;
                }
                Some(' ') if old_remaining > 0 && new_remaining > 0 => {
                    old_remaining -= 1;
                    new_remaining -= 1;
                    kind = DiffLineKind::Context;
                    hunk_line = true;
                }
                Some('\\') => {
                    kind = DiffLineKind::Meta;
                    hunk_line = true;
                }
                _ => {
                    // Malformed/short hunk: end it and classify this line as outside the hunk.
                    old_remaining = 0;
                    new_remaining = 0;
                }
            }
        }

        if !hunk_line {
            if line.starts_with("diff --git ") {
                push_file(&mut parsed.files, &mut current);
                current = Some(DiffFile {
                    path: git_header_path(line).unwrap_or_else(|| "Diff".to_owned()),
                    lines: Vec::new(),
                });
                current_from_git_header = true;
                hunk_seen = false;
                kind = DiffLineKind::FileHeader;
            } else if line.starts_with("--- ") {
                if current.is_none() || (!current_from_git_header && hunk_seen) {
                    push_file(&mut parsed.files, &mut current);
                    current = Some(DiffFile {
                        path: header_path(line, "--- ").unwrap_or_else(|| "Diff".to_owned()),
                        lines: Vec::new(),
                    });
                    current_from_git_header = false;
                    hunk_seen = false;
                }
                kind = DiffLineKind::FileHeader;
            } else if line.starts_with("+++ ") {
                if current.is_none() {
                    current = Some(DiffFile {
                        path: "Diff".to_owned(),
                        lines: Vec::new(),
                    });
                }
                if let Some(path) = header_path(line, "+++ ")
                    && let Some(file) = current.as_mut()
                {
                    file.path = path;
                }
                current_from_git_header = false;
                kind = DiffLineKind::FileHeader;
            } else if line.starts_with("@@") {
                if current.is_none() {
                    current = Some(DiffFile {
                        path: "Diff".to_owned(),
                        lines: Vec::new(),
                    });
                }
                if let Some((old, new)) = hunk_counts(line) {
                    old_remaining = old;
                    new_remaining = new;
                }
                current_from_git_header = false;
                hunk_seen = true;
                kind = DiffLineKind::HunkHeader;
            } else {
                kind = match line.chars().next() {
                    Some('+') => DiffLineKind::Added,
                    Some('-') => DiffLineKind::Removed,
                    Some(' ') => DiffLineKind::Context,
                    _ => DiffLineKind::Meta,
                };
                if line == "\\ No newline at end of file" {
                    kind = DiffLineKind::Meta;
                }
            }
        }

        if current.is_none() {
            current = Some(DiffFile {
                path: "Diff".to_owned(),
                lines: Vec::new(),
            });
        }
        let (text, clipped) = clip_line(line);
        if clipped {
            parsed.clipped_lines += 1;
        }
        parsed.shown_lines += 1;
        match kind {
            DiffLineKind::Added => parsed.added += 1,
            DiffLineKind::Removed => parsed.removed += 1,
            _ => {}
        }
        if let Some(file) = current.as_mut() {
            file.lines.push(DiffLine {
                kind,
                text,
                clipped,
            });
        }
    }
    push_file(&mut parsed.files, &mut current);
    parsed
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn parses_files_hunks_headers_and_counts_added_removed_lines() {
        let raw = "\
diff --git a/apps/desktop/src/a.rs b/apps/desktop/src/a.rs
index 1111111..2222222 100644
--- a/apps/desktop/src/a.rs
+++ b/apps/desktop/src/a.rs
@@ -1,4 +1,5 @@ fn demo() {
 fn demo() {
-    old_call();
+    new_call();
+    extra_call();
     keep();
 }
diff --git a/docs/old.md b/docs/new.md
new file mode 100644
--- /dev/null
+++ b/docs/new.md
@@ -0,0 +1,2 @@
+# Title
+Body
";
        let parsed = parse_unified_diff(raw);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].path, "apps/desktop/src/a.rs");
        assert_eq!(parsed.files[1].path, "docs/new.md");
        assert_eq!(parsed.added, 4);
        assert_eq!(parsed.removed, 1);
        assert_eq!(parsed.shown_lines, 18);
        assert!(!parsed.truncated_lines);
        assert!(!parsed.is_empty());
        let kinds = parsed.files[0]
            .lines
            .iter()
            .map(|line| line.kind)
            .collect::<Vec<_>>();
        assert_eq!(kinds[0], DiffLineKind::FileHeader);
        assert!(kinds.contains(&DiffLineKind::HunkHeader));
        assert!(kinds.contains(&DiffLineKind::Added));
        assert!(kinds.contains(&DiffLineKind::Removed));
        assert!(kinds.contains(&DiffLineKind::Context));
        assert!(
            parsed.files[0]
                .lines
                .iter()
                .any(|line| line.kind == DiffLineKind::Added && line.text == "+    new_call();")
        );
        assert!(
            parsed.files[0]
                .lines
                .iter()
                .any(|line| line.kind == DiffLineKind::Removed && line.text == "-    old_call();")
        );
    }

    #[test]
    fn removed_text_that_looks_like_file_header_stays_in_hunk() {
        let raw = "\
--- a/file.txt
+++ b/file.txt
@@ -1,2 +1,1 @@
 keep
--- not a new file
";
        let parsed = parse_unified_diff(raw);
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].path, "file.txt");
        assert_eq!(parsed.removed, 1);
        let removed = parsed.files[0]
            .lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Removed)
            .expect("removed line");
        assert_eq!(removed.text, "--- not a new file");
    }

    #[test]
    fn empty_and_large_diffs_are_bounded_with_clear_truncation() {
        assert!(parse_unified_diff("").is_empty());
        assert!(parse_unified_diff(" \n\t\n").is_empty());

        let mut raw = String::from("--- a/big.txt\n+++ b/big.txt\n@@ -1,400 +1,400 @@\n");
        for index in 0..400 {
            let _ = writeln!(&mut raw, "+line {index}");
        }
        let parsed = parse_unified_diff(&raw);
        assert!(parsed.truncated_lines);
        assert_eq!(parsed.shown_lines, DIFF_MAX_RENDER_LINES);
        assert_eq!(parsed.added, DIFF_MAX_RENDER_LINES - 3);
        let note = parsed.truncation_note().expect("truncation notice");
        assert!(note.contains("first 320 lines"), "{note}");
        assert!(note.contains("Diff truncated"), "{note}");

        let long = format!("+{}", "x".repeat(DIFF_MAX_LINE_CHARS + 20));
        let parsed = parse_unified_diff(&format!("{long}\n"));
        assert_eq!(parsed.clipped_lines, 1);
        let line = &parsed.files[0].lines[0];
        assert!(line.clipped);
        assert!(line.text.ends_with('…'));
        assert_eq!(line.text.chars().count(), DIFF_MAX_LINE_CHARS + 1);
        assert!(
            parsed
                .truncation_note()
                .unwrap_or_default()
                .contains("long line shortened")
        );
    }

    #[test]
    fn tolerates_bare_multiple_patches_binary_meta_and_malformed_text() {
        let raw = "\
--- a/one.txt
+++ b/one.txt
@@ -1 +1 @@
-old
+new
--- a/two.txt
+++ b/two.txt
@@ -1,2 +1,2 @@
 same
+added
Binary files a/three.bin and b/three.bin differ
";
        let parsed = parse_unified_diff(raw);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].path, "one.txt");
        assert_eq!(parsed.files[1].path, "two.txt");
        assert_eq!(parsed.added, 2);
        assert_eq!(parsed.removed, 1);

        let plain = parse_unified_diff("not a unified patch\nsecond line\n");
        assert_eq!(plain.files.len(), 1);
        assert_eq!(plain.files[0].path, "Diff");
        assert_eq!(plain.shown_lines, 2);
        assert_eq!(plain.files[0].lines[0].kind, DiffLineKind::Meta);
    }
}

#[cfg(test)]
mod line_budget_tests {
    use super::*;

    fn big_diff(added: usize) -> String {
        let mut raw = format!(
            "diff --git a/big.txt b/big.txt\n--- a/big.txt\n+++ b/big.txt\n@@ -0,0 +1,{added} @@\n"
        );
        for index in 1..=added {
            raw.push_str(&format!("+line {index}\n"));
        }
        raw
    }

    #[test]
    fn the_first_batch_shows_320_lines_and_names_the_budget() {
        let parsed = parse_unified_diff_limited(&big_diff(1000), DIFF_MAX_RENDER_LINES);
        assert_eq!(parsed.shown_lines, DIFF_MAX_RENDER_LINES);
        assert!(parsed.truncated_lines);
        assert_eq!(parsed.line_limit, DIFF_MAX_RENDER_LINES);
        let note = parsed.truncation_note().expect("truncation note");
        assert!(note.contains("first 320 lines"), "{note}");
    }

    #[test]
    fn a_diff_within_the_budget_has_no_note_and_no_truncation() {
        let parsed = parse_unified_diff_limited(&big_diff(10), DIFF_MAX_RENDER_LINES);
        assert!(!parsed.truncated_lines);
        assert!(parsed.truncation_note().is_none());
    }

    #[test]
    fn show_more_batches_grow_the_budget_and_stop_at_the_safety_cap() {
        assert_eq!(next_line_limit(DIFF_MAX_RENDER_LINES), 640);
        assert_eq!(next_line_limit(960), DIFF_HARD_MAX_LINES);
        assert_eq!(next_line_limit(DIFF_HARD_MAX_LINES), DIFF_HARD_MAX_LINES);

        let parsed = parse_unified_diff_limited(&big_diff(5000), DIFF_HARD_MAX_LINES);
        assert_eq!(
            parsed.shown_lines, DIFF_HARD_MAX_LINES,
            "never above the safety cap"
        );
        let note = parsed.truncation_note().expect("note stays");
        assert!(note.contains("safety limit"), "{note}");
    }

    #[test]
    fn a_limit_above_the_cap_is_clamped_not_honoured() {
        let parsed = parse_unified_diff_limited(&big_diff(5000), 1_000_000);
        assert_eq!(parsed.line_limit, DIFF_HARD_MAX_LINES);
        assert_eq!(parsed.shown_lines, DIFF_HARD_MAX_LINES);
    }
}
