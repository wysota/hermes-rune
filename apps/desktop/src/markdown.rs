//! Small Markdown reader for the Rune transcript: headings, paragraphs, lists, quotes, pipe
//! tables and fenced code (including an unterminated fence while a reply is still streaming),
//! plus inline emphasis/code spans. It is deliberately block-level and side-effect free so it
//! can be tested without Rune.

use std::cell::RefCell;

use rune_highlights::{Highlighter, Lang, Token};

use crate::media::{LinePart, split_media_line};

/// Explicit HTML policy: no raw HTML tag or attribute is trusted or executed. Everything is kept
/// as literal text (safe fallback); link targets accept only http(s), mailto, local paths and
/// internal `#...` targets, so `javascript:`/`data:text/html` links stay plain text.
pub const HTML_POLICY: &str =
    "Raw HTML is rendered as literal text; no tags, attributes, event handlers or scripts execute.";
pub const HTML_ALLOWED_TAGS: &[&str] = &[];
pub const HTML_ALLOWED_ATTRS: &[&str] = &[];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Paragraph(String),
    Media {
        path: String,
    },
    Image {
        alt: String,
        url: String,
    },
    Heading {
        level: u8,
        text: String,
    },
    Code {
        lang: String,
        code: String,
    },
    ListItem {
        marker: String,
        indent: usize,
        text: String,
    },
    Quote(String),
    Table {
        headers: Vec<String>,
        alignments: Vec<TableAlign>,
        rows: Vec<Vec<String>>,
    },
    Rule,
    /// `::preview{file="…"}` / `[Preview: …](#preview/…)` — an inline preview card.
    Preview {
        target: String,
        label: String,
        height: Option<u32>,
    },
    /// A plugin/transcript directive `::name{key="value"}`.
    Directive {
        name: String,
        attrs: Vec<(String, String)>,
        source: String,
    },
    /// Display math (`$$…$$`, `\[…\]`).
    Math {
        expression: String,
    },
    /// `[^id]: text` footnote definition rendered as a compact note.
    Footnote {
        id: String,
        text: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineSpan {
    pub start: usize,
    pub end: usize,
    pub style: InlineStyle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineLink {
    pub start: usize,
    pub end: usize,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineMention {
    pub start: usize,
    pub end: usize,
    pub kind: String,
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Default)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<InlineSpan>,
    pub links: Vec<InlineLink>,
    pub mentions: Vec<InlineMention>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxClass {
    Keyword,
    String,
    Comment,
    Number,
    Function,
    Type,
    Property,
    Punctuation,
    Variable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub start: usize,
    pub end: usize,
    pub class: SyntaxClass,
}

/// Split a Markdown document into renderable blocks.
pub fn parse_blocks(source: &str) -> Vec<Block> {
    parse_blocks_with(source, false)
}

/// Streaming variant: soft line breaks stay line breaks, so buffered prose can appear line by
/// line while the answer is arriving.
pub fn parse_blocks_streaming(source: &str) -> Vec<Block> {
    parse_blocks_with(source, true)
}

fn parse_blocks_with(source: &str, preserve_lines: bool) -> Vec<Block> {
    let normalized = preprocess_markdown(source);
    let lines: Vec<&str> = normalized.lines().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();

        // Fenced code, including an unterminated fence during streaming.
        if let Some(fence) = fence_marker(trimmed) {
            let marker = &trimmed[..fence];
            let lang = trimmed[fence..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_owned();
            let mut code = String::new();
            index += 1;
            while index < lines.len() {
                let candidate = lines[index].trim_start();
                if candidate.starts_with(marker) && candidate[marker.len()..].trim().is_empty() {
                    index += 1;
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[index]);
                index += 1;
            }
            blocks.push(Block::Code { lang, code });
            continue;
        }

        if trimmed.is_empty() {
            index += 1;
            continue;
        }

        // Inline preview directives and preview links.
        if let Some(block) = parse_preview_line(trimmed) {
            blocks.push(block);
            index += 1;
            continue;
        }
        if let Some(block) = parse_directive_line(trimmed) {
            blocks.push(block);
            index += 1;
            continue;
        }

        // Display math: $$ … $$, \[ … \].
        if let Some((block, consumed)) = parse_math_block(&lines, index) {
            blocks.push(block);
            index += consumed;
            continue;
        }

        // Standalone `@image:` / media-bearing `@file:` reference lines render as media.
        if let Some(block) = parse_media_reference_line(trimmed) {
            blocks.push(block);
            index += 1;
            continue;
        }

        // Standalone Markdown image line: `![alt](https://host/image.png)` or a local path.
        if let Some((alt, url)) = parse_image_line(trimmed) {
            blocks.push(Block::Image { alt, url });
            index += 1;
            continue;
        }

        // `MEDIA:<path>` directives (whole-line or inline in prose) become media blocks so the
        // chat view can render the referenced image/file instead of showing the raw path.
        if let Some(parts) = split_media_line(line) {
            for part in parts {
                match part {
                    LinePart::Text(text) => {
                        let text = text.trim();
                        if !text.is_empty() {
                            blocks.push(Block::Paragraph(text.to_owned()));
                        }
                    }
                    LinePart::Media(path) => blocks.push(Block::Media { path }),
                }
            }
            index += 1;
            continue;
        }

        if let Some((level, text)) = heading(trimmed) {
            blocks.push(Block::Heading {
                level,
                text: text.to_owned(),
            });
            index += 1;
            continue;
        }

        if is_rule(trimmed) {
            blocks.push(Block::Rule);
            index += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix('>') {
            let mut quote = rest.trim_start().to_owned();
            index += 1;
            while index < lines.len() {
                let next = lines[index].trim_start();
                let Some(more) = next.strip_prefix('>') else {
                    break;
                };
                if !quote.is_empty() {
                    quote.push(' ');
                }
                quote.push_str(more.trim_start());
                index += 1;
            }
            blocks.push(Block::Quote(quote));
            continue;
        }

        if let Some((marker, text)) = list_item(trimmed) {
            let (marker, text) = if let Some(done) = text.strip_prefix("[ ] ") {
                ("☐".to_owned(), done.trim_start().to_owned())
            } else if let Some(done) = text
                .strip_prefix("[x] ")
                .or_else(|| text.strip_prefix("[X] "))
            {
                ("☑".to_owned(), done.trim_start().to_owned())
            } else {
                (marker.to_owned(), text.to_owned())
            };
            blocks.push(Block::ListItem {
                marker,
                indent: indent.min(12),
                text,
            });
            index += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("[^")
            && let Some((id, text)) = rest.split_once("]:")
        {
            let id = id.trim();
            if !id.is_empty() {
                blocks.push(Block::Footnote {
                    id: id.to_owned(),
                    text: text.trim().to_owned(),
                });
                index += 1;
                continue;
            }
        }

        // GFM-style pipe table: header row followed by a delimiter row (`|---|:---:|---:|`).
        if let Some((headers, alignments)) = table_start(&lines, index) {
            index += 2;
            let mut rows = Vec::new();
            while index < lines.len() {
                let row_line = lines[index].trim();
                if row_line.is_empty() || !row_line.contains('|') {
                    break;
                }
                let cells = split_table_row(row_line);
                let mut row = Vec::with_capacity(headers.len());
                for column in 0..headers.len() {
                    row.push(cells.get(column).cloned().unwrap_or_default());
                }
                rows.push(row);
                index += 1;
            }
            blocks.push(Block::Table {
                headers,
                alignments,
                rows,
            });
            continue;
        }

        // Paragraph: join soft-wrapped lines with spaces until a blank line or another block.
        let mut paragraph = trimmed.trim_end().to_owned();
        index += 1;
        while index < lines.len() {
            let next = lines[index];
            let next_trimmed = next.trim_start();
            if next_trimmed.is_empty()
                || fence_marker(next_trimmed).is_some()
                || parse_preview_line(next_trimmed).is_some()
                || parse_directive_line(next_trimmed).is_some()
                || parse_math_block(&lines, index).is_some()
                || parse_media_reference_line(next_trimmed).is_some()
                || parse_image_line(next_trimmed).is_some()
                || next_trimmed.contains("MEDIA:")
                || heading(next_trimmed).is_some()
                || is_rule(next_trimmed)
                || next_trimmed.starts_with('>')
                || list_item(next_trimmed).is_some()
                || table_start(&lines, index).is_some()
            {
                break;
            }
            paragraph.push(if preserve_lines { '\n' } else { ' ' });
            paragraph.push_str(next_trimmed.trim_end());
            index += 1;
        }
        blocks.push(Block::Paragraph(paragraph));
    }
    blocks
}

fn parse_image_line(line: &str) -> Option<(String, String)> {
    let body = line.trim().strip_prefix("![")?;
    let alt_end = body.find("](")?;
    let alt = body[..alt_end].trim().to_owned();
    let rest = &body[alt_end + 2..];
    let close = rest.rfind(')')?;
    if !rest[close + 1..].trim().is_empty() {
        return None;
    }
    let target = rest[..close].trim();
    let raw_url = if let Some(after) = target.strip_prefix('<') {
        after.split_once('>')?.0.trim()
    } else {
        target.split_whitespace().next()?
    };
    if raw_url.is_empty() || raw_url.contains(['\n', '\r']) {
        return None;
    }
    let lower = raw_url.to_ascii_lowercase();
    let allowed = lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:image/")
        || lower.starts_with("file:///")
        || lower.starts_with("~/")
        || (lower.starts_with('/') && !lower.starts_with("//"))
        || is_windows_absolute_path(raw_url);
    if !allowed {
        return None;
    }
    let url = raw_url.strip_prefix("file://").unwrap_or(raw_url);
    Some((alt, url.to_owned()))
}

fn is_windows_absolute_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

/// Normalise prose-level citation transport markers and orphan `[n]` markers into a string the
/// Markdown reader can parse without leaking protocol glyphs.
fn preprocess_markdown(source: &str) -> String {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let (text, embedded_images) =
        hermes_protocol::markers::extract_embedded_data_images(&normalized);
    let without_reasoning = strip_reasoning_blocks(&text);
    let mut out = strip_citations(&without_reasoning);
    for image in embedded_images {
        out.push_str("\n\n![attached image](");
        out.push_str(&image);
        out.push_str(")\n\n");
    }
    out
}

const REASONING_TAGS: &[&str] = &[
    "think",
    "thinking",
    "reasoning",
    "thought",
    "reasoning_scratchpad",
    "scratchpad",
    "analysis",
];

fn strip_reasoning_blocks(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = String::new();
    let mut prose = String::new();
    let mut fixture: Option<(char, usize)> = None;
    let flush_prose = |prose: &mut String, out: &mut String| {
        if !prose.is_empty() {
            out.push_str(&remove_reasoning_in_prose(prose));
            prose.clear();
        }
    };
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some((fence_char, fence_len)) = fixture {
            out.push_str(line);
            if index + 1 < lines.len() {
                out.push('\n');
            }
            let run = trimmed.chars().take_while(|c| *c == fence_char).count();
            if run >= fence_len && trimmed[run..].trim().is_empty() {
                fixture = None;
            }
            continue;
        }
        if let Some(fence) = fence_marker(trimmed) {
            let fence_char = trimmed.chars().next().unwrap_or('`');
            flush_prose(&mut prose, &mut out);
            out.push_str(line);
            if index + 1 < lines.len() {
                out.push('\n');
            }
            fixture = Some((fence_char, fence));
            continue;
        }
        prose.push_str(line);
        prose.push('\n');
    }
    flush_prose(&mut prose, &mut out);
    out.trim_end_matches('\n').to_owned()
}

fn remove_reasoning_in_prose(text: &str) -> String {
    let mut current = text.to_owned();
    loop {
        let lower = current.to_ascii_lowercase();
        let Some((start, tag, open_end)) = find_reasoning_open(&lower) else {
            break;
        };
        let close = format!("</{tag}>");
        if let Some(relative) = lower[open_end..].find(&close) {
            let end = open_end + relative + close.len();
            let before = current[..start].chars().next_back();
            let after = current[end..].chars().next();
            let replacement = if before
                .zip(after)
                .is_some_and(|(a, b)| !a.is_whitespace() && !b.is_whitespace())
            {
                " "
            } else {
                ""
            };
            current.replace_range(start..end, replacement);
            continue;
        }
        // An open tag at the start of a line is a streaming/unclosed reasoning block: hide the
        // remainder of the prose segment. A tag named mid-sentence stays literal.
        let line_start = current[..start]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        if current[line_start..start].trim().is_empty() {
            current.truncate(line_start);
            break;
        }
        break;
    }
    // Remove stray closing tags at line ends/starts.
    for tag in REASONING_TAGS {
        let close = format!("</{tag}>");
        let lower = current.to_ascii_lowercase();
        let mut search = 0;
        while let Some(relative) = lower[search..].find(&close) {
            let start = search + relative;
            let end = start + close.len();
            let line_start = current[..start]
                .rfind('\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            let line_end = current[end..]
                .find('\n')
                .map(|index| end + index)
                .unwrap_or(current.len());
            if current[line_start..start].trim().is_empty()
                || current[end..line_end].trim().is_empty()
            {
                current.replace_range(start..end, "");
                break;
            }
            search = end;
        }
    }
    current
}

fn find_reasoning_open(lower: &str) -> Option<(usize, &'static str, usize)> {
    let mut search = 0usize;
    while let Some(relative) = lower[search..].find('<') {
        let start = search + relative;
        let rest = &lower[start + 1..];
        for tag in REASONING_TAGS {
            if rest.starts_with(tag) {
                let after = start + 1 + tag.len();
                if lower[after..].starts_with('>') {
                    return Some((start, tag, after + 1));
                }
            }
        }
        search = start + 1;
    }
    None
}

fn strip_citations(text: &str) -> String {
    let source_ids = collect_source_list_ids(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = String::new();
    let mut fixture: Option<(char, usize)> = None;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some((fence_char, fence_len)) = fixture {
            out.push_str(line);
            if index + 1 < lines.len() {
                out.push('\n');
            }
            let run = trimmed.chars().take_while(|c| *c == fence_char).count();
            if run >= fence_len && trimmed[run..].trim().is_empty() {
                fixture = None;
            }
            continue;
        }
        if let Some(fence) = fence_marker(trimmed) {
            let fence_char = trimmed.chars().next().unwrap_or('`');
            out.push_str(line);
            if index + 1 < lines.len() {
                out.push('\n');
            }
            fixture = Some((fence_char, fence));
            continue;
        }
        out.push_str(&strip_citations_in_line(line, &source_ids));
        if index + 1 < lines.len() {
            out.push('\n');
        }
    }
    out
}

fn collect_source_list_ids(text: &str) -> std::collections::HashSet<String> {
    let mut ids = std::collections::HashSet::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut header_index = None;
    let mut in_fence = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let heading = trimmed
            .trim_start_matches('#')
            .trim()
            .trim_matches('*')
            .trim()
            .trim_end_matches(':')
            .trim();
        if heading.eq_ignore_ascii_case("sources") {
            header_index = Some(index);
        }
    }
    let Some(header_index) = header_index else {
        return ids;
    };
    let mut in_fence = false;
    for line in lines.iter().skip(header_index + 1) {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let line = trimmed.trim_start_matches(['-', '*', '+']).trim();
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some((id_part, after)) = rest.split_once(']') else {
            continue;
        };
        if !after.trim_start().starts_with("http://") && !after.trim_start().starts_with("https://")
        {
            continue;
        }
        if id_part
            .split(',')
            .all(|id| !id.trim().is_empty() && id.trim().chars().all(|c| c.is_ascii_digit()))
        {
            for id in id_part.split(',') {
                ids.insert(id.trim().to_owned());
            }
        }
    }
    ids
}

fn strip_citations_in_line(line: &str, source_ids: &std::collections::HashSet<String>) -> String {
    // Preserve inline code spans verbatim.
    let mut out = String::new();
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                out.push('`');
                out.push_str(&after[..end]);
                out.push('`');
                rest = &after[end + 1..];
                continue;
            }
            // An unmatched backtick (for example mid-stream) is prose, not an infinite loop.
            out.push('`');
            rest = after;
            continue;
        }
        let next_code = rest.find('`').unwrap_or(rest.len());
        let segment = &rest[..next_code];
        out.push_str(&strip_citations_in_prose(segment, source_ids));
        rest = &rest[next_code..];
    }
    out
}

fn strip_citations_in_prose(
    segment: &str,
    source_ids: &std::collections::HashSet<String>,
) -> String {
    let mut out = String::new();
    let chars: Vec<char> = segment.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        // Gemini grounding transport markers: U+E200 ... U+E201, optional `cite` after E200.
        if ch == '\u{E200}' {
            index += 1;
            if chars
                .get(index..index + 4)
                .is_some_and(|slice| slice == ['c', 'i', 't', 'e'])
            {
                index += 4;
            }
            while index < chars.len() && chars[index] != '\u{E201}' {
                index += 1;
            }
            if index < chars.len() {
                index += 1;
            }
            continue;
        }
        if chars[index..].starts_with(&['c', 'i', 't', 'e', 't', 'u', 'r', 'n']) {
            let start = index;
            let mut cursor = index + 8;
            let mut matched = false;
            loop {
                let digit_start = cursor;
                while cursor < chars.len() && chars[cursor].is_ascii_digit() {
                    cursor += 1;
                }
                if cursor == digit_start
                    || !chars[cursor..].starts_with(&['s', 'e', 'a', 'r', 'c', 'h'])
                {
                    break;
                }
                cursor += 6;
                let digit_start = cursor;
                while cursor < chars.len() && chars[cursor].is_ascii_digit() {
                    cursor += 1;
                }
                if cursor == digit_start {
                    break;
                }
                matched = true;
                if chars[cursor..].starts_with(&['t', 'u', 'r', 'n']) {
                    continue;
                }
                break;
            }
            if matched {
                index = cursor;
                continue;
            }
            if index > start {
                out.push(ch);
                index += 1;
                continue;
            }
        }
        if ch == '['
            && let Some((id_part, end)) = numeric_citation_at(&chars, index)
        {
            let keep = id_part.split(',').all(|id| source_ids.contains(id.trim()));
            if keep {
                out.extend(&chars[index..end]);
            }
            index = end;
            continue;
        }
        out.push(ch);
        index += 1;
    }
    out
}

fn numeric_citation_at(chars: &[char], start: usize) -> Option<(String, usize)> {
    if start > 0 {
        let previous = chars[start - 1];
        if !(previous.is_alphanumeric()
            || matches!(
                previous,
                ')' | ']' | '.' | ',' | '!' | '?' | ':' | ';' | '"' | '\'' | '”' | '’'
            ))
        {
            return None;
        }
    }
    let mut cursor = start + 1;
    let mut body = String::new();
    while cursor < chars.len() && chars[cursor] != ']' {
        let c = chars[cursor];
        if !(c.is_ascii_digit() || c == ',' || c.is_whitespace()) {
            return None;
        }
        body.push(c);
        cursor += 1;
    }
    if cursor >= chars.len() || body.trim().is_empty() {
        return None;
    }
    if chars.get(cursor + 1) == Some(&'(') {
        return None;
    }
    if !body
        .split(',')
        .all(|id| !id.trim().is_empty() && id.trim().chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    Some((body, cursor + 1))
}

fn parse_preview_line(trimmed: &str) -> Option<Block> {
    let trimmed = trimmed.trim();
    // `[Preview: label](#preview/...)` as a whole line.
    if let Some(rest) = trimmed.strip_prefix("[Preview:")
        && let Some((label, target)) = rest.split_once("](#preview")
    {
        let target = target.trim_end_matches(')').trim();
        let target = target
            .strip_prefix(':')
            .or_else(|| target.strip_prefix('/'))
            .unwrap_or(target);
        let decoded = percent_decode(target);
        let label = label.trim().to_owned();
        return Some(Block::Preview {
            label: if label.is_empty() {
                crate::media::display_name(&decoded)
            } else {
                label
            },
            target: decoded,
            height: None,
        });
    }
    if let Some(attrs) = trimmed.strip_prefix("::preview") {
        let attrs_text = attrs.trim();
        if let Some(inner) = attrs_text
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        {
            let attrs = parse_directive_attrs(inner);
            let target = attrs
                .iter()
                .find(|(key, _)| key == "file" || key == "target")
                .map(|(_, value)| percent_decode(value))
                .unwrap_or_default();
            if !target.is_empty() {
                let height = attrs
                    .iter()
                    .find(|(key, _)| key == "height")
                    .and_then(|(_, value)| value.trim().parse::<u32>().ok())
                    .map(|height| height.clamp(120, 1200));
                return Some(Block::Preview {
                    label: crate::media::display_name(&target),
                    target,
                    height,
                });
            }
        }
    }
    None
}

fn parse_directive_line(trimmed: &str) -> Option<Block> {
    let trimmed = trimmed.trim();
    let rest = trimmed.strip_prefix("::")?;
    let name_len = rest
        .chars()
        .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .count();
    if name_len == 0 {
        return None;
    }
    let name = &rest[..name_len];
    let after = &rest[name_len..];
    if name == "preview" {
        return None;
    }
    let attrs_text = after
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))?;
    if rest[..name_len].is_empty() {
        return None;
    }
    Some(Block::Directive {
        name: name.to_owned(),
        attrs: parse_directive_attrs(attrs_text),
        source: trimmed.to_owned(),
    })
}

fn parse_directive_attrs(input: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let mut rest = input.trim();
    while !rest.is_empty() {
        let key_len = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .count();
        if key_len == 0 {
            break;
        }
        let key = rest[..key_len].to_owned();
        rest = rest[key_len..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            break;
        };
        rest = after_eq.trim_start();
        let value = if let Some(after_quote) = rest.strip_prefix('"') {
            if let Some(end) = after_quote.find('"') {
                let value = after_quote[..end].to_owned();
                rest = after_quote[end + 1..].trim_start();
                value
            } else {
                break;
            }
        } else if let Some(after_quote) = rest.strip_prefix('\'') {
            if let Some(end) = after_quote.find('\'') {
                let value = after_quote[..end].to_owned();
                rest = after_quote[end + 1..].trim_start();
                value
            } else {
                break;
            }
        } else {
            let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
            let value = rest[..end].to_owned();
            rest = rest[end..].trim_start();
            value
        };
        attrs.push((key, value));
    }
    attrs
}

fn parse_math_block(lines: &[&str], index: usize) -> Option<(Block, usize)> {
    let line = lines.get(index)?;
    let trimmed = line.trim();
    if let Some(inner) = trimmed
        .strip_prefix("$$")
        .and_then(|rest| rest.strip_suffix("$$"))
        .filter(|inner| !inner.contains("$$"))
        .filter(|inner| !inner.trim().is_empty() && trimmed.len() > 4)
    {
        return Some((
            Block::Math {
                expression: inner.trim().to_owned(),
            },
            1,
        ));
    }
    if trimmed == "$$" || trimmed == "\\[" {
        let close = if trimmed == "$$" { "$$" } else { "\\]" };
        let mut expression = Vec::new();
        let mut cursor = index + 1;
        while cursor < lines.len() {
            if lines[cursor].trim() == close {
                return Some((
                    Block::Math {
                        expression: expression.join("\n").trim().to_owned(),
                    },
                    cursor - index + 1,
                ));
            }
            expression.push(lines[cursor]);
            cursor += 1;
        }
        return None;
    }
    // Hugging display math: `$$\begin{aligned}` … `\end{aligned}$$` (and `\[ … \]`).
    for (open, close) in [("$$", "$$"), ("\\[", "\\]")] {
        if let Some(first) = trimmed.strip_prefix(open)
            && !first.is_empty()
            && !first.ends_with(close)
        {
            let mut pieces = vec![first.trim_end().to_owned()];
            let mut cursor = index + 1;
            while cursor < lines.len() {
                let current = lines[cursor].trim();
                if let Some(last) = current.strip_suffix(close) {
                    if !last.trim().is_empty() {
                        pieces.push(last.trim_end().to_owned());
                    }
                    return Some((
                        Block::Math {
                            expression: pieces.join("\n").trim().to_owned(),
                        },
                        cursor - index + 1,
                    ));
                }
                pieces.push(lines[cursor].to_owned());
                cursor += 1;
            }
            return None;
        }
    }
    if let Some(inner) = trimmed
        .strip_prefix("\\[")
        .and_then(|rest| rest.strip_suffix("\\]"))
    {
        return Some((
            Block::Math {
                expression: inner.trim().to_owned(),
            },
            1,
        ));
    }
    None
}

fn parse_media_reference_line(trimmed: &str) -> Option<Block> {
    if let Some((kind, value)) = parse_reference_token(trimmed) {
        let normalized = crate::media::normalize_source(&value);
        if kind == "image" && !value.is_empty() && value.chars().all(|c| !c.is_whitespace()) {
            return Some(Block::Image {
                alt: image_label(&normalized),
                url: normalized,
            });
        }
        if kind == "file" {
            if crate::media::is_image_path(&normalized) {
                return Some(Block::Image {
                    alt: image_label(&normalized),
                    url: normalized,
                });
            }
            if crate::media::is_audio_path(&normalized) || crate::media::is_video_path(&normalized)
            {
                return Some(Block::Media { path: normalized });
            }
        }
    }
    None
}

fn parse_reference_token(trimmed: &str) -> Option<(String, String)> {
    let rest = trimmed.strip_prefix('@')?;
    let (kind, after) = rest.split_once(':')?;
    if !matches!(
        kind,
        "file" | "folder" | "url" | "image" | "tool" | "line" | "terminal" | "session"
    ) {
        return None;
    }
    let (value, consumed) = parse_reference_value(after)?;
    if consumed != after.len() {
        return None;
    }
    Some((kind.to_owned(), value))
}

fn parse_reference_value(rest: &str) -> Option<(String, usize)> {
    let rest = rest.trim_end();
    if rest.is_empty() {
        return None;
    }
    if let Some(quote) = rest
        .chars()
        .next()
        .filter(|c| matches!(c, '`' | '"' | '\''))
    {
        let after = &rest[quote.len_utf8()..];
        let end = after.find(quote)?;
        return Some((
            after[..end].trim().to_owned(),
            quote.len_utf8() + end + quote.len_utf8(),
        ));
    }
    let value = rest.trim_end_matches([',', '.', ';', '!', '?']).trim();
    if value.is_empty() {
        return None;
    }
    Some((value.to_owned(), value.len()))
}

fn image_label(path: &str) -> String {
    crate::media::display_name(path)
}

pub(crate) fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&value[index + 1..index + 3], 16)
        {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn table_start(lines: &[&str], index: usize) -> Option<(Vec<String>, Vec<TableAlign>)> {
    let header_line = lines.get(index)?.trim();
    let delimiter_line = lines.get(index + 1)?.trim();
    if !header_line.contains('|') || !delimiter_line.contains('|') {
        return None;
    }
    let headers = split_table_row(header_line);
    if headers.is_empty() {
        return None;
    }
    let alignments = split_table_row(delimiter_line)
        .iter()
        .map(|cell| delimiter_align(cell))
        .collect::<Option<Vec<_>>>()?;
    (headers.len() == alignments.len()).then_some((headers, alignments))
}

fn delimiter_align(cell: &str) -> Option<TableAlign> {
    let cell = cell.trim();
    if cell.is_empty() {
        return None;
    }
    let left = cell.starts_with(':');
    let right = cell.ends_with(':');
    let inner = cell.strip_prefix(':').unwrap_or(cell);
    let inner = inner.strip_suffix(':').unwrap_or(inner);
    if inner.is_empty() || !inner.chars().all(|c| c == '-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => TableAlign::Center,
        (false, true) => TableAlign::Right,
        _ => TableAlign::Left,
    })
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let body = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let body = if ends_with_table_pipe(body) {
        &body[..body.len() - 1]
    } else {
        body
    };
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if chars.peek() == Some(&'|') {
                chars.next();
                cell.push('|');
            } else {
                cell.push('\\');
            }
        } else if c == '|' {
            cells.push(cell.trim().to_owned());
            cell.clear();
        } else {
            cell.push(c);
        }
    }
    cells.push(cell.trim().to_owned());
    cells
}

fn ends_with_table_pipe(body: &str) -> bool {
    let Some(prefix) = body.strip_suffix('|') else {
        return false;
    };
    prefix.chars().rev().take_while(|c| *c == '\\').count() % 2 == 0
}

fn fence_marker(trimmed: &str) -> Option<usize> {
    for marker in ["```", "~~~"] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            // Info strings may follow, but a longer run is still the fence.
            let run = rest
                .chars()
                .take_while(|c| *c == marker.chars().next().unwrap())
                .count();
            return Some(marker.len() + run);
        }
    }
    None
}

fn heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim_end();
    Some((hashes as u8, text))
}

fn is_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3 && {
        let first = compact.chars().next().unwrap_or(' ');
        matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
    }
}

fn list_item(trimmed: &str) -> Option<(&str, &str)> {
    for marker in ["- ", "* ", "+ "] {
        if let Some(text) = trimmed.strip_prefix(marker) {
            return Some((&marker[..1], text));
        }
    }
    // Models often emit Unicode bullet characters instead of ASCII Markdown markers.
    for marker in ["•", "◦", "▪", "▫", "‣", "∙", "●", "○"] {
        if let Some(text) = trimmed.strip_prefix(marker) {
            return Some((marker, text.trim_start_matches([' ', '\t'])));
        }
    }
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits <= 3 {
        let rest = &trimmed[digits..];
        if let Some(text) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((&trimmed[..digits + 1], text));
        }
    }
    None
}

/// Parse inline emphasis, code and links into plain text plus styled byte ranges. The returned
/// ranges are UTF-8 byte offsets into `Inline::text` (what Rune's `rich` takes). Explicit
/// Markdown links and bare http(s)/email addresses become clickable link ranges.
pub fn parse_inline(source: &str) -> Inline {
    let cleaned = strip_transport_markers(source);
    let mut out = Inline::default();
    parse_inline_segment(&cleaned, InlineStyle::default(), &mut out, true);
    out
}

/// Remove Gemini grounding transport markers (`\u{E200}…\u{E201}` and bare
/// `citeturn<n>search<m>` runs) even when the text bypassed block preprocessing.
fn strip_transport_markers(source: &str) -> String {
    if !source.contains('\u{E200}') && !source.contains("citeturn") {
        return source.to_owned();
    }
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            out.push('`');
            out.push_str(&after[..end]);
            out.push('`');
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('\u{E200}') {
            let skip = after
                .find('\u{E201}')
                .map(|end| end + '\u{E201}'.len_utf8());
            rest = skip.map(|consumed| &after[consumed..]).unwrap_or(after);
            continue;
        }
        if rest.starts_with("citeturn") {
            let mut cursor = "citeturn".len();
            let mut valid = false;
            loop {
                let digits_start = cursor;
                while rest[cursor..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
                {
                    cursor += rest[cursor..].chars().next().unwrap().len_utf8();
                }
                if cursor == digits_start || !rest[cursor..].starts_with("search") {
                    break;
                }
                cursor += "search".len();
                let search_start = cursor;
                while rest[cursor..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
                {
                    cursor += rest[cursor..].chars().next().unwrap().len_utf8();
                }
                if cursor == search_start {
                    break;
                }
                valid = true;
                if rest[cursor..].starts_with("turn") {
                    cursor += "turn".len();
                    continue;
                }
                break;
            }
            if valid {
                rest = &rest[cursor..];
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn parse_inline_segment(source: &str, style: InlineStyle, out: &mut Inline, autolink: bool) {
    let mut rest = source;
    while !rest.is_empty() {
        if let Some((url, consumed)) = parse_url_directive(rest) {
            let start = out.text.len();
            push_styled(out, &url, style, false);
            let end = out.text.len();
            out.links
                .retain(|link| link.end <= start || link.start >= end);
            out.links.push(InlineLink {
                start,
                end,
                target: url,
            });
            rest = &rest[consumed..];
            continue;
        }
        // Preview-pane markdown links are internal UI targets, never visible prose.
        if let Some(consumed) = parse_preview_markdown_consumed(rest) {
            rest = &rest[consumed..];
            continue;
        }
        if let Some((value, consumed)) = parse_inline_math(rest) {
            let mut math_style = style;
            math_style.code = true;
            push_styled(out, &value, math_style, false);
            rest = &rest[consumed..];
            continue;
        }
        if let Some((kind, id, label, consumed)) = parse_hermes_reference(rest) {
            let start = out.text.len();
            push_styled(out, &label, style, false);
            let end = out.text.len();
            out.mentions.push(InlineMention {
                start,
                end,
                kind: kind.clone(),
                id: id.clone(),
                label: label.clone(),
            });
            if kind == "url" {
                if let Some(target) = link_target(&id) {
                    out.links.push(InlineLink { start, end, target });
                }
            } else if kind == "session" {
                out.links.push(InlineLink {
                    start,
                    end,
                    target: format!("#session/{}", id),
                });
            }
            rest = &rest[consumed..];
            continue;
        }
        if let Some((kind, id, label, consumed)) = parse_canonical_directive(rest) {
            let start = out.text.len();
            push_styled(out, &label, style, false);
            let end = out.text.len();
            out.mentions.push(InlineMention {
                start,
                end,
                kind,
                id,
                label,
            });
            rest = &rest[consumed..];
            continue;
        }
        if let Some((label, consumed)) = parse_slash_skill(rest, &out.text) {
            let start = out.text.len();
            push_styled(out, &label, style, false);
            let end = out.text.len();
            out.mentions.push(InlineMention {
                start,
                end,
                kind: "skill".to_owned(),
                id: format!("/{label}"),
                label,
            });
            rest = &rest[consumed..];
            continue;
        }
        if let Some((label, id, consumed)) = parse_blob_image(rest) {
            let start = out.text.len();
            push_styled(out, &label, style, false);
            let end = out.text.len();
            out.mentions.push(InlineMention {
                start,
                end,
                kind: "image".to_owned(),
                id,
                label,
            });
            rest = &rest[consumed..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            let mut code_style = style;
            code_style.code = true;
            push_styled(out, &after[..end], code_style, false);
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
        {
            let inner = &after[..end];
            if !inner.trim().is_empty() {
                let mut bold = style;
                bold.bold = true;
                parse_inline_segment(inner, bold, out, autolink);
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("~~")
            && let Some(end) = after.find("~~")
            && !after[..end].trim().is_empty()
        {
            // Rune spans have no strike flag in this spike; keep the text and drop markers.
            push_styled(out, &after[..end], style, autolink);
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('*')
            && let Some(end) = after.find('*')
        {
            let inner = &after[..end];
            if !inner.trim().is_empty() && !inner.starts_with('*') {
                let mut italic = style;
                italic.italic = true;
                parse_inline_segment(inner, italic, out, autolink);
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('[')
            && let Some(label_end) = after.find("](")
        {
            let link_rest = &after[label_end + 2..];
            if let Some(url_end) = link_rest.find(')') {
                let label = &after[..label_end];
                let raw_target = &link_rest[..url_end];
                if !label.is_empty() {
                    let start = out.text.len();
                    parse_inline_segment(label, style, out, false);
                    let end = out.text.len();
                    if end > start
                        && let Some(target) = link_target(raw_target)
                    {
                        out.links
                            .retain(|link| link.end <= start || link.start >= end);
                        out.links.push(InlineLink { start, end, target });
                    }
                    rest = &link_rest[url_end + 1..];
                    continue;
                }
            }
        }
        // Plain text up to the next Markdown punctuation, so the common path is one push.
        let next = next_inline_special(rest, &out.text).unwrap_or(rest.len());
        push_styled(out, &rest[..next], style, autolink);
        rest = &rest[next..];
    }
}

fn next_inline_special(rest: &str, before: &str) -> Option<usize> {
    let first_len = rest.chars().next().map(char::len_utf8).unwrap_or(0);
    for (offset, ch) in rest.char_indices().skip(1) {
        let candidate = &rest[offset..];
        let hit = match ch {
            '`' | '*' | '~' | '[' => true,
            '$' | '\\' => parse_inline_math(candidate).is_some(),
            '@' => parse_hermes_reference(candidate).is_some(),
            ':' => parse_canonical_directive(candidate).is_some(),
            '/' => {
                let previous = rest[..offset]
                    .chars()
                    .next_back()
                    .or_else(|| before.chars().next_back());
                previous.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{'))
                    && candidate[1..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic())
            }
            _ => false,
        };
        if hit {
            return Some(offset);
        }
        if offset >= first_len && ch.is_whitespace() {
            // Nothing to do; keeps the scanner linear without special cases.
        }
    }
    None
}

fn parse_preview_markdown_consumed(rest: &str) -> Option<usize> {
    if !rest.starts_with("[Preview:") {
        return None;
    }
    let close = rest.find("](#preview")?;
    let tail = &rest[close + 2..];
    let end = tail.find(')')?;
    Some(close + 2 + end + 1)
}

fn parse_inline_math(rest: &str) -> Option<(String, usize)> {
    if let Some(after) = rest.strip_prefix("\\(") {
        let end = after.find("\\)")?;
        let body = after[..end].trim();
        if !body.is_empty() {
            return Some((body.to_owned(), 2 + end + 2));
        }
    }
    if let Some(after) = rest.strip_prefix('$') {
        if after.starts_with('$') || after.starts_with(char::is_whitespace) {
            return None;
        }
        let mut end = None;
        let mut escaped = false;
        for (offset, ch) in after.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '$' {
                end = Some(offset);
                break;
            }
            if ch == '\n' {
                return None;
            }
        }
        let end = end?;
        let body = &after[..end];
        if body.is_empty()
            || body.ends_with(char::is_whitespace)
            || (body.chars().next().is_some_and(|c| c.is_ascii_digit())
                && !body.contains(['^', '_', '\\', '=', '+', '/', '*', '{', '}']))
        {
            return None;
        }
        return Some((body.to_owned(), 1 + end + 1));
    }
    None
}

fn parse_hermes_reference(rest: &str) -> Option<(String, String, String, usize)> {
    let after_at = rest.strip_prefix('@')?;
    let colon = after_at.find(':')?;
    let kind = &after_at[..colon];
    if !matches!(
        kind,
        "file" | "folder" | "url" | "image" | "tool" | "line" | "terminal" | "session"
    ) {
        return None;
    }
    let after_colon = &after_at[colon + 1..];
    let (value, value_consumed) = if let Some(quote) = after_colon
        .chars()
        .next()
        .filter(|c| matches!(c, '`' | '"' | '\''))
    {
        let quoted = &after_colon[quote.len_utf8()..];
        let end = quoted.find(quote)?;
        (
            quoted[..end].trim().to_owned(),
            quote.len_utf8() + end + quote.len_utf8(),
        )
    } else {
        let end = after_colon
            .find(char::is_whitespace)
            .unwrap_or(after_colon.len());
        let raw = &after_colon[..end];
        let trimmed = raw.trim_end_matches([',', '.', ';', '!', '?']);
        if trimmed.is_empty() {
            return None;
        }
        (trimmed.to_owned(), trimmed.len())
    };
    let consumed = 1 + colon + 1 + value_consumed;
    let label = reference_label(kind, &value);
    Some((kind.to_owned(), value, label, consumed))
}

fn reference_label(kind: &str, value: &str) -> String {
    match kind {
        "terminal" => value.to_owned(),
        "session" => {
            let session = value.rsplit('/').next().unwrap_or(value);
            if session.chars().count() > 10 {
                format!("{}…", session.chars().take(8).collect::<String>())
            } else {
                session.to_owned()
            }
        }
        "url" => value
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("www.")
            .to_owned(),
        _ => value.trim_start_matches("./").to_owned(),
    }
}

fn parse_canonical_directive(rest: &str) -> Option<(String, String, String, usize)> {
    let after_colon = rest.strip_prefix(':')?;
    if after_colon.starts_with(':') {
        return None;
    }
    let type_len = after_colon
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .count();
    if type_len == 0 {
        return None;
    }
    let kind = &after_colon[..type_len];
    let after_kind = &after_colon[type_len..];
    let after_open = after_kind.strip_prefix('[')?;
    let close = after_open.find(']')?;
    let value = after_open[..close].trim().to_owned();
    if value.is_empty() {
        return None;
    }
    let mut consumed = 1 + type_len + 1 + close + 1;
    let mut label = value.clone();
    if let Some(attr_rest) = after_open[close + 1..].strip_prefix('{')
        && let Some(end) = attr_rest.find('}')
    {
        let attrs = &attr_rest[..end];
        for pair in attrs.split_whitespace() {
            if let Some(name) = pair.strip_prefix("name=") {
                let name = name.trim_matches(['"', '\'']);
                if !name.is_empty() {
                    label = name.to_owned();
                }
            }
        }
        consumed += 1 + end + 1;
    }
    Some((kind.to_owned(), value, label, consumed))
}

fn parse_slash_skill(rest: &str, before: &str) -> Option<(String, usize)> {
    if !rest.starts_with('/') {
        return None;
    }
    if before
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | '[' | '{'))
    {
        return None;
    }
    let after = &rest[1..];
    let name_len = after
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .count();
    if name_len == 0
        || !after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    if after[name_len..].starts_with('/') {
        return None;
    }
    let label = after[..name_len].to_owned();
    Some((label, 1 + name_len))
}

fn parse_blob_image(rest: &str) -> Option<(String, String, usize)> {
    let body = rest.strip_prefix("![")?;
    let label_end = body.find("](")?;
    let label = body[..label_end].trim().to_owned();
    let after = &body[label_end + 2..];
    let close = after.find(')')?;
    let target = after[..close].trim();
    if !target.starts_with("blob:") {
        return None;
    }
    Some((
        if label.is_empty() {
            "image".to_owned()
        } else {
            label
        },
        target.to_owned(),
        2 + label_end + 2 + close + 1,
    ))
}

/// Hermes `@url:` references (`@url:` followed by a backtick/single/double quoted or bare
/// http(s) URL) are display syntax, not code: render the URL itself as a clickable link.
fn parse_url_directive(rest: &str) -> Option<(String, usize)> {
    let after = rest.strip_prefix("@url:")?;
    let (raw, tail_consumed) = if let Some(quoted) = after.strip_prefix('`') {
        let end = quoted.find('`')?;
        (&quoted[..end], end + 2)
    } else if let Some(quoted) = after.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], end + 2)
    } else if let Some(quoted) = after.strip_prefix('\'') {
        let end = quoted.find('\'')?;
        (&quoted[..end], end + 2)
    } else {
        let end = after
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after.len());
        (&after[..end], end)
    };
    let value = raw.trim();
    if value.is_empty() || value.contains('\n') || value.contains('\r') {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None;
    }
    link_target(value)?;
    Some((value.to_owned(), "@url:".len() + tail_consumed))
}

fn push_styled(out: &mut Inline, text: &str, style: InlineStyle, autolink: bool) {
    if text.is_empty() {
        return;
    }
    let start = out.text.len();
    out.text.push_str(text);
    let end = out.text.len();
    if autolink && !style.code {
        collect_auto_links(text, start, &mut out.links);
    }
    if style == InlineStyle::default() {
        return;
    }
    if let Some(last) = out.spans.last_mut()
        && last.style == style
        && last.end == start
    {
        last.end = end;
        return;
    }
    out.spans.push(InlineSpan { start, end, style });
}

fn link_target(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let (raw, spaced) = if let Some(inner) = trimmed
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
    {
        (inner.trim(), true)
    } else {
        (trimmed, false)
    };
    if raw.is_empty() || (!spaced && raw.chars().any(char::is_whitespace)) {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(raw.to_owned());
    }
    if lower.starts_with("mailto:") && raw.len() > "mailto:".len() {
        return Some(raw.to_owned());
    }
    if is_email_address(raw) {
        return Some(format!("mailto:{raw}"));
    }
    if lower.starts_with("#session/")
        || lower.starts_with("#preview/")
        || lower.starts_with("#preview:")
        || lower.starts_with("#media:")
    {
        return Some(raw.to_owned());
    }
    if lower.starts_with("file:///")
        || lower.starts_with("~/")
        || (lower.starts_with('/') && !lower.starts_with("//"))
        || is_windows_absolute_path(raw)
    {
        return Some(raw.to_owned());
    }
    None
}

fn is_email_address(candidate: &str) -> bool {
    let Some((local, domain)) = candidate.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || local.starts_with('.')
        || local.ends_with('.')
        || !local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-'))
    {
        return false;
    }
    let Some((_, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.contains('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        && tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn starts_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn collect_auto_links(text: &str, base: usize, links: &mut Vec<InlineLink>) {
    let mut offset = 0usize;
    while offset < text.len() {
        let rest = &text[offset..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        let before = text[..offset].chars().next_back();
        let boundary = before.is_none_or(|previous| {
            !previous.is_alphanumeric() && !matches!(previous, '_' | '.' | '%' | '+' | '-')
        });
        let is_http =
            starts_ignore_ascii_case(rest, "http://") || starts_ignore_ascii_case(rest, "https://");
        if is_http
            && before.is_none_or(|previous| {
                !previous.is_alphanumeric() && !matches!(previous, '_' | '/')
            })
        {
            let mut end = offset + ch.len_utf8();
            for (relative, candidate) in rest.char_indices().skip(1) {
                if candidate.is_whitespace() || matches!(candidate, '<' | '>' | '"' | '\'' | '`') {
                    break;
                }
                end = offset + relative + candidate.len_utf8();
            }
            let raw = &text[offset..end];
            let mut trimmed = raw.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']);
            if trimmed.len() <= "https://".len() || trimmed.ends_with("://") {
                offset += ch.len_utf8();
                continue;
            }
            // Put back balanced closing parentheses that belong to the URL itself.
            if raw.ends_with(')') && trimmed.matches('(').count() > trimmed.matches(')').count() {
                trimmed = &raw[..trimmed.len() + 1];
            }
            if let Some(target) = link_target(trimmed) {
                links.push(InlineLink {
                    start: base + offset,
                    end: base + offset + trimmed.len(),
                    target,
                });
                offset += trimmed.len();
                continue;
            }
            offset += ch.len_utf8();
            continue;
        }
        if boundary && (ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '%' | '+' | '-')) {
            let mut local_end = offset;
            for (relative, candidate) in rest.char_indices() {
                if candidate.is_ascii_alphanumeric()
                    || matches!(candidate, '.' | '_' | '%' | '+' | '-')
                {
                    local_end = offset + relative + candidate.len_utf8();
                } else {
                    break;
                }
            }
            if let Some(after_at) = text
                .get(local_end..)
                .and_then(|tail| tail.strip_prefix('@'))
            {
                let domain_start = local_end + 1;
                let mut domain_end = domain_start;
                for (relative, candidate) in text[domain_start..].char_indices() {
                    if candidate.is_ascii_alphanumeric() || matches!(candidate, '.' | '-') {
                        domain_end = domain_start + relative + candidate.len_utf8();
                    } else {
                        break;
                    }
                }
                let mut domain = &text[domain_start..domain_end];
                while domain.ends_with('.') || domain.ends_with('-') {
                    domain = &domain[..domain.len() - 1];
                }
                if !domain.is_empty() {
                    let candidate = &text[offset..domain_start + domain.len()];
                    if is_email_address(candidate) {
                        links.push(InlineLink {
                            start: base + offset,
                            end: base + offset + candidate.len(),
                            target: format!("mailto:{candidate}"),
                        });
                        offset += candidate.len();
                        continue;
                    }
                }
                let _ = after_at;
            }
        }
        offset += ch.len_utf8();
    }
}

thread_local! {
    static HIGHLIGHTER: RefCell<Highlighter> = RefCell::new(Highlighter::new());
}

/// Token spans for a fenced code block. Unknown/empty languages return no spans. Colours are
/// applied by the view from the returned semantic classes.
pub fn highlight_code(lang: &str, code: &str) -> Vec<SyntaxSpan> {
    let language = match lang.trim() {
        "" => return Vec::new(),
        name => match Lang::from_name(name) {
            Some(lang) if lang != Lang::PLAIN => lang,
            _ => return Vec::new(),
        },
    };
    HIGHLIGHTER.with(|cell| {
        let mut highlighter = cell.borrow_mut();
        let tokens: Vec<(std::ops::Range<usize>, Token)> = highlighter.highlight(language, code);
        let mut spans: Vec<SyntaxSpan> = tokens
            .into_iter()
            .filter_map(|(range, token)| {
                let class = syntax_class(token.name())?;
                let start = range.start.min(code.len());
                let end = range.end.min(code.len());
                (start < end).then_some(SyntaxSpan { start, end, class })
            })
            .collect();
        // Highlights may emit adjacent captures of the same class; merge to keep span counts low.
        let mut merged: Vec<SyntaxSpan> = Vec::with_capacity(spans.len());
        for span in spans.drain(..) {
            if let Some(last) = merged.last_mut()
                && last.class == span.class
                && last.end == span.start
            {
                last.end = span.end;
                continue;
            }
            merged.push(span);
        }
        merged
    })
}

fn syntax_class(name: &str) -> Option<SyntaxClass> {
    let root = name.split('.').next().unwrap_or(name);
    Some(match root {
        "keyword" | "tag" => SyntaxClass::Keyword,
        "string" => SyntaxClass::String,
        "comment" => SyntaxClass::Comment,
        "number" | "constant" | "boolean" => SyntaxClass::Number,
        "function" | "method" | "macro" => SyntaxClass::Function,
        "type" | "constructor" | "class" | "namespace" | "module" => SyntaxClass::Type,
        "property" | "attribute" | "field" => SyntaxClass::Property,
        "operator" | "punctuation" | "delimiter" => SyntaxClass::Punctuation,
        "variable" | "parameter" | "label" => SyntaxClass::Variable,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_quotes_rules_and_paragraphs() {
        let blocks = parse_blocks(
            "# Title\n\nHello **world**\nsecond line\n\n- one\n- two\n3. three\n\n> quoted\n> words\n\n---\n",
        );
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Title".to_owned()
                },
                Block::Paragraph("Hello **world** second line".to_owned()),
                Block::ListItem {
                    marker: "-".to_owned(),
                    indent: 0,
                    text: "one".to_owned()
                },
                Block::ListItem {
                    marker: "-".to_owned(),
                    indent: 0,
                    text: "two".to_owned()
                },
                Block::ListItem {
                    marker: "3.".to_owned(),
                    indent: 0,
                    text: "three".to_owned()
                },
                Block::Quote("quoted words".to_owned()),
                Block::Rule,
            ]
        );
    }

    #[test]
    fn unicode_bullet_lines_parse_as_list_items() {
        let blocks = parse_blocks(
            "Trzy drogi:\n• A — usunąć wpis\n• B — przestawić na MQTT 5\n  ◦ nested detail\n",
        );
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph("Trzy drogi:".to_owned()),
                Block::ListItem {
                    marker: "•".to_owned(),
                    indent: 0,
                    text: "A — usunąć wpis".to_owned(),
                },
                Block::ListItem {
                    marker: "•".to_owned(),
                    indent: 0,
                    text: "B — przestawić na MQTT 5".to_owned(),
                },
                Block::ListItem {
                    marker: "◦".to_owned(),
                    indent: 2,
                    text: "nested detail".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn unclosed_fence_renders_remaining_text_as_code_while_streaming() {
        let blocks = parse_blocks("Before\n\n```rust\nfn main() {\n    println!(\"hi\");\n");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], Block::Paragraph("Before".to_owned()));
        match &blocks[1] {
            Block::Code { lang, code } => {
                assert_eq!(lang, "rust");
                assert_eq!(code, "fn main() {\n    println!(\"hi\");");
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn closed_fence_does_not_consume_following_paragraph() {
        let blocks = parse_blocks("```python\nprint('x')\n```\nAfter");
        assert_eq!(
            blocks,
            vec![
                Block::Code {
                    lang: "python".to_owned(),
                    code: "print('x')".to_owned()
                },
                Block::Paragraph("After".to_owned()),
            ]
        );
    }

    #[test]
    fn inline_markers_are_stripped_and_spans_use_byte_offsets() {
        let inline = parse_inline("Hi **bold** and `code` plus *it* and [link](https://x)");
        assert_eq!(inline.text, "Hi bold and code plus it and link");
        let styled: Vec<(String, InlineStyle)> = inline
            .spans
            .iter()
            .map(|span| (inline.text[span.start..span.end].to_owned(), span.style))
            .collect();
        assert!(styled.contains(&(
            "bold".to_owned(),
            InlineStyle {
                bold: true,
                ..Default::default()
            }
        )));
        assert!(styled.contains(&(
            "code".to_owned(),
            InlineStyle {
                code: true,
                ..Default::default()
            }
        )));
        assert!(styled.contains(&(
            "it".to_owned(),
            InlineStyle {
                italic: true,
                ..Default::default()
            }
        )));
        // Links render as their label with a clickable range carrying the destination.
        assert!(inline.text.ends_with("and link"));
        assert!(!inline.text.contains("https://"));
        assert_eq!(inline.links.len(), 1);
        let link = &inline.links[0];
        assert_eq!(&inline.text[link.start..link.end], "link");
        assert_eq!(link.target, "https://x");
    }

    #[test]
    fn bare_urls_and_emails_become_links_but_code_stays_plain() {
        let inline = parse_inline(
            "Visit https://example.com/docs, or email ada@example.com. Code `https://ignored.test` and **bold https://x.y/z** plus [mail](mailto:hi@example.com).",
        );
        let described: Vec<(&str, &str)> = inline
            .links
            .iter()
            .map(|link| (&inline.text[link.start..link.end], link.target.as_str()))
            .collect();
        assert_eq!(
            described,
            [
                ("https://example.com/docs", "https://example.com/docs"),
                ("ada@example.com", "mailto:ada@example.com"),
                ("https://x.y/z", "https://x.y/z"),
                ("mail", "mailto:hi@example.com"),
            ]
        );
        assert!(
            !inline
                .links
                .iter()
                .any(|link| { inline.text[link.start..link.end].contains("ignored") })
        );
    }

    #[test]
    fn hermes_url_directives_render_as_clickable_urls() {
        let url = "http://localhost:1/?state=abc&iss=https://accounts.google.com&scope=email%20https://www.googleapis.com/auth/gmail.readonly";
        let inline = parse_inline(&format!("@url:`{url}`"));
        assert_eq!(inline.text, url);
        assert!(inline.spans.iter().all(|span| !span.style.code));
        assert_eq!(inline.links.len(), 1);
        let link = &inline.links[0];
        assert_eq!(&inline.text[link.start..link.end], url);
        assert_eq!(link.target, url);

        let mixed = parse_inline("see @url:https://a.test/x and @url:`https://b.test/y?z=1` now");
        assert_eq!(
            mixed.text,
            "see https://a.test/x and https://b.test/y?z=1 now"
        );
        let targets: Vec<&str> = mixed
            .links
            .iter()
            .map(|link| link.target.as_str())
            .collect();
        assert_eq!(targets, ["https://a.test/x", "https://b.test/y?z=1"]);
    }

    #[test]
    fn markdown_image_lines_become_image_blocks_but_fenced_examples_stay_code() {
        let url = "https://inv.lab.dom.wysota.org/uploads/assets/Asset-image28-FMfFPzCCVW.png";
        let blocks = parse_blocks(&format!(
            "![GL.iNet Slate 7 (GL-BE3600)]({url})\n\nText before\n![Alt text]({url} \"Title\")\n\n```md\n![not an image]({url})\n```"
        ));
        assert_eq!(
            blocks[0],
            Block::Image {
                alt: "GL.iNet Slate 7 (GL-BE3600)".to_owned(),
                url: url.to_owned(),
            }
        );
        assert_eq!(blocks[1], Block::Paragraph("Text before".to_owned()));
        assert_eq!(
            blocks[2],
            Block::Image {
                alt: "Alt text".to_owned(),
                url: url.to_owned(),
            }
        );
        assert!(matches!(&blocks[3], Block::Code { code, .. } if code.contains("![not an image]")));
        assert_eq!(
            parse_blocks("![local](/tmp/a.png)"),
            vec![Block::Image {
                alt: "local".to_owned(),
                url: "/tmp/a.png".to_owned(),
            }]
        );
    }

    #[test]
    fn media_directives_become_media_blocks_but_fenced_examples_stay_code() {
        let blocks = parse_blocks(
            "MEDIA:/home/wysota/.hermes/cache/scratch/cat.jpg\n\nBrown tabby.\n\n```text\nMEDIA:/tmp/example.png\n```",
        );
        assert_eq!(
            blocks[0],
            Block::Media {
                path: "/home/wysota/.hermes/cache/scratch/cat.jpg".to_owned()
            }
        );
        assert_eq!(blocks[1], Block::Paragraph("Brown tabby.".to_owned()));
        assert!(
            matches!(&blocks[2], Block::Code { code, .. } if code.contains("MEDIA:/tmp/example.png"))
        );
    }

    #[test]
    fn inline_handles_unicode_offsets_and_unmatched_markers_literally() {
        let inline = parse_inline("Zażółć **gęślą** `jaźń` *x");
        assert_eq!(inline.text, "Zażółć gęślą jaźń *x");
        for span in &inline.spans {
            assert!(inline.text.is_char_boundary(span.start));
            assert!(inline.text.is_char_boundary(span.end));
        }
        let bold = inline.spans.iter().find(|s| s.style.bold).unwrap();
        assert_eq!(&inline.text[bold.start..bold.end], "gęślą");
    }

    #[test]
    fn nested_emphasis_merges_styles() {
        let inline = parse_inline("**bold with `code` inside**");
        assert_eq!(inline.text, "bold with code inside");
        let code = inline.spans.iter().find(|s| s.style.code).unwrap();
        assert!(code.style.bold);
        assert_eq!(&inline.text[code.start..code.end], "code");
    }

    #[test]
    fn parses_pipe_tables_with_alignment_and_cell_padding() {
        let blocks = parse_blocks(
            "| Name | Score | Note |\n|:---|:---:|---:|\n| **Ada** | 10 | ok |\n| Bob | 9 |\n",
        );
        assert_eq!(
            blocks,
            vec![Block::Table {
                headers: vec!["Name".to_owned(), "Score".to_owned(), "Note".to_owned()],
                alignments: vec![TableAlign::Left, TableAlign::Center, TableAlign::Right,],
                rows: vec![
                    vec!["**Ada**".to_owned(), "10".to_owned(), "ok".to_owned()],
                    vec!["Bob".to_owned(), "9".to_owned(), String::new()],
                ],
            }]
        );
    }

    #[test]
    fn tables_handle_escaped_pipes_and_interrupt_paragraphs() {
        let blocks = parse_blocks(
            "Before\n| A | B |\n| --- | --- |\n| x \\| y | z |\n\nAfter | not a table",
        );
        assert_eq!(blocks[0], Block::Paragraph("Before".to_owned()));
        assert_eq!(
            blocks[1],
            Block::Table {
                headers: vec!["A".to_owned(), "B".to_owned()],
                alignments: vec![TableAlign::Left, TableAlign::Left],
                rows: vec![vec!["x | y".to_owned(), "z".to_owned()]],
            }
        );
        assert_eq!(
            blocks[2],
            Block::Paragraph("After | not a table".to_owned())
        );

        // A partial table while streaming still renders as soon as the delimiter row arrives.
        let streaming = parse_blocks("| A | B |\n| --- | --- |\n| 1 |");
        assert!(matches!(
            &streaming[0],
            Block::Table { rows, .. } if rows == &vec![vec!["1".to_owned(), String::new()]]
        ));
    }

    #[test]
    fn syntax_spans_cover_valid_ranges_and_skip_plain_or_unknown() {
        assert!(highlight_code("", "fn main() {}").is_empty());
        assert!(highlight_code("definitely-not-a-language", "x = 1").is_empty());
        let code = "fn main() {\n    let x = \"hello\";\n    // note\n}";
        let spans = highlight_code("rust", code);
        assert!(!spans.is_empty());
        assert!(spans.iter().any(|span| span.class == SyntaxClass::Keyword));
        assert!(spans.iter().any(|span| span.class == SyntaxClass::String));
        assert!(spans.iter().any(|span| span.class == SyntaxClass::Comment));
        let mut offset = 0;
        for span in &spans {
            assert!(span.start >= offset);
            assert!(span.end > span.start);
            assert!(span.end <= code.len());
            assert!(code.is_char_boundary(span.start) && code.is_char_boundary(span.end));
            offset = span.end;
        }
    }
    /// Decision for HER-243: a `@file:` / `@folder:` chip shows its value without a leading `./`, and
    /// the mention keeps the value the agent sent. `@url:` is a link that shows the URL as sent.
    #[test]
    fn reference_chips_keep_the_sent_value_in_the_mention_id() {
        let file = parse_inline("open @file:secret.txt now");
        let mention = file.mentions.first().expect("file mention");
        assert_eq!(
            (mention.kind.as_str(), mention.id.as_str()),
            ("file", "secret.txt")
        );
        assert_eq!(mention.label, "secret.txt");
        assert_eq!(file.text, "open secret.txt now");

        let dotted = parse_inline("@file:./src/lib.rs");
        assert_eq!(dotted.mentions[0].id, "./src/lib.rs");
        assert_eq!(dotted.mentions[0].label, "src/lib.rs");

        // `@url:` is a link, not a mention, and its visible text is the full URL.
        let url = parse_inline("@url:https://example.test/a?b=1");
        assert_eq!(url.links[0].target, "https://example.test/a?b=1");
        assert_eq!(url.text, "https://example.test/a?b=1");
    }

    #[test]
    fn references_canonical_directives_and_skills_become_mentions() {
        let inline = parse_inline(
            "See @file:src/main.rs and @folder:\"My Docs\" plus @tool:read @line:src/main.rs:12 @terminal:bash and @session:work/abc123456789 and :skill[release]{name=Release} and /work then /usr/local/bin",
        );
        let kinds: Vec<&str> = inline
            .mentions
            .iter()
            .map(|mention| mention.kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            [
                "file", "folder", "tool", "line", "terminal", "session", "skill", "skill"
            ]
        );
        let canonical = &inline.mentions[6];
        assert_eq!(
            (
                canonical.kind.as_str(),
                canonical.id.as_str(),
                canonical.label.as_str()
            ),
            ("skill", "release", "Release")
        );
        let skill = &inline.mentions[7];
        assert_eq!((skill.id.as_str(), skill.label.as_str()), ("/work", "work"));
        assert!(inline.text.contains("/usr/local/bin"));
        // Mid-sentence slash paths stay plain text.
        assert_eq!(inline.mentions.len(), 8);
        assert!(
            inline
                .mentions
                .iter()
                .any(|mention| mention.kind == "folder" && mention.id == "My Docs")
        );
        // Session refs carry an internal link target.
        assert!(
            inline
                .links
                .iter()
                .any(|link| link.target == "#session/work/abc123456789")
        );
        // A URL reference is still a clickable URL.
        let url = parse_inline("open @url:`https://example.test/ab`");
        assert_eq!(url.text, "open https://example.test/ab");
        // Canonical directive supports a name label.
        let canonical = parse_inline("see :file[src/lib.rs]{name=Lib}");
        assert_eq!(canonical.text, "see Lib");
        assert_eq!(canonical.mentions[0].kind, "file");
        assert_eq!(canonical.mentions[0].id, "src/lib.rs");
    }

    #[test]
    fn embedded_data_images_become_image_blocks() {
        let data = format!("data:image/png;base64,{}", "A".repeat(120));
        let blocks = parse_blocks(&format!(
            "describe this{{\"type\":\"image_url\",\"image_url\":{{\"url\":\"{data}\"}}}} thanks"
        ));
        assert!(
            blocks
                .iter()
                .any(|block| matches!(block, Block::Image { url, .. } if url == &data))
        );
        let paragraph = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            paragraph.contains("describe thisthanks") || paragraph.contains("describe this thanks")
        );
        assert!(!paragraph.contains("image_url"));
    }

    #[test]
    fn local_images_audio_and_preview_directives_parse_as_media() {
        assert_eq!(
            parse_blocks("![cat](~/pics/cat.png)"),
            vec![Block::Image {
                alt: "cat".to_owned(),
                url: "~/pics/cat.png".to_owned(),
            }]
        );
        assert_eq!(
            parse_blocks("![cat](<~/pics/cat one.png>)"),
            vec![Block::Image {
                alt: "cat".to_owned(),
                url: "~/pics/cat one.png".to_owned(),
            }]
        );
        assert_eq!(
            parse_blocks("@file:/tmp/clip.mp4"),
            vec![Block::Media {
                path: "/tmp/clip.mp4".to_owned()
            }]
        );
        assert_eq!(
            parse_blocks("MEDIA:/tmp/audio.flac"),
            vec![Block::Media {
                path: "/tmp/audio.flac".to_owned()
            }]
        );
        assert_eq!(
            parse_blocks("@file:file:///tmp/photo.png"),
            vec![Block::Image {
                alt: "photo.png".to_owned(),
                url: "/tmp/photo.png".to_owned(),
            }]
        );
        assert_eq!(
            parse_blocks("@image:/tmp/shot.png"),
            vec![Block::Image {
                alt: "shot.png".to_owned(),
                url: "/tmp/shot.png".to_owned(),
            }]
        );
        assert_eq!(
            parse_blocks("::preview{file=\"notes.md\" height=\"300\"}"),
            vec![Block::Preview {
                target: "notes.md".to_owned(),
                label: "notes.md".to_owned(),
                height: Some(300),
            }]
        );
        assert_eq!(
            parse_blocks("[Preview: report](#preview/%2Ftmp%2Freport.pdf)"),
            vec![Block::Preview {
                target: "/tmp/report.pdf".to_owned(),
                label: "report".to_owned(),
                height: None,
            }]
        );
        assert_eq!(
            parse_blocks("::weather{city=\"Paris\" unit=\"c\"}"),
            vec![Block::Directive {
                name: "weather".to_owned(),
                attrs: vec![
                    ("city".to_owned(), "Paris".to_owned()),
                    ("unit".to_owned(), "c".to_owned()),
                ],
                source: "::weather{city=\"Paris\" unit=\"c\"}".to_owned(),
            }]
        );
    }

    #[test]
    fn math_reasoning_citations_and_file_links_are_normalised() {
        let inline = parse_inline("Energy $E = mc^2$ and \\(x^2\\), price $5 and $10 stays prose.");
        assert!(inline.text.contains("E = mc^2"));
        assert!(inline.text.contains("x^2"));
        assert!(inline.text.contains("$5 and $10"));
        assert!(inline.spans.iter().any(|span| span.style.code));

        let blocks = parse_blocks("$$\n\\frac{a}{b}\n$$\n\n\\[x+y\\]\n\n$$z = 1$$\n");
        let expressions: Vec<&str> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Math { expression } => Some(expression.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(expressions, ["\\frac{a}{b}", "x+y", "z = 1"]);

        let reasoning = parse_blocks(
            "<think>secret chain of thought</think>Visible answer.\n\n```\n<think>code stays</think>\n```",
        );
        assert!(
            reasoning
                .iter()
                .all(|block| !format!("{block:?}").contains("secret chain"))
        );
        assert!(
            reasoning
                .iter()
                .any(|block| matches!(block, Block::Code { code, .. } if code.contains("<think>code stays</think>")))
        );

        let cited =
            parse_blocks("Fact [1] and orphan[9].\n\n## Sources\n\n[1] https://example.test/a\n");
        let paragraph = cited
            .iter()
            .find_map(|block| match block {
                Block::Paragraph(text) => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or("");
        assert!(paragraph.contains("Fact [1]"));
        assert!(!paragraph.contains("[9]"));
        assert!(!paragraph.contains('\u{E200}'));

        let gemini = parse_inline("Answer\u{E200}citeturn0search01\u{E201}.");
        assert_eq!(gemini.text, "Answer.");

        let link =
            parse_inline("See [report](/tmp/report.pdf) and [notes](file:///home/u/notes.md).");
        let targets: Vec<&str> = link.links.iter().map(|link| link.target.as_str()).collect();
        assert_eq!(targets, ["/tmp/report.pdf", "file:///home/u/notes.md"]);
    }

    #[test]
    fn hugging_display_math_and_escaped_inline_dollars_parse() {
        let blocks = parse_blocks("$$\\begin{aligned}\nx &= 1\n\\end{aligned}$$\n\n$$\na+b\n$$");
        let expressions: Vec<&str> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Math { expression } => Some(expression.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(expressions.len(), 2);
        assert!(expressions[0].contains("\\begin{aligned}"));
        assert!(expressions[0].ends_with("\\end{aligned}"));
        assert_eq!(expressions[1], "a+b");
        let inline = parse_inline("cost $x + \\$5$ end");
        assert!(inline.text.contains("x + \\$5"));
    }

    #[test]
    fn angle_bracket_file_links_keep_spaces() {
        let inline =
            parse_inline("See [notes](<~/My Notes/todo.md>) and [report](</tmp/My Report.pdf>).");
        let targets: Vec<&str> = inline
            .links
            .iter()
            .map(|link| link.target.as_str())
            .collect();
        assert_eq!(targets, ["~/My Notes/todo.md", "/tmp/My Report.pdf"]);
    }

    #[test]
    fn unmatched_backtick_text_is_kept_without_hanging() {
        let blocks = parse_blocks("Streaming `code and [1] citation");
        let text = format!("{blocks:?}");
        assert!(text.contains("Streaming"));
        assert!(text.contains("`code and"));
        let streaming = parse_blocks_streaming("here is `unfinished");
        assert!(!streaming.is_empty());
    }

    #[test]
    fn preview_markers_in_prose_are_removed_from_visible_text() {
        let inline = parse_inline("Look [Preview: report](#preview/%2Ftmp%2Freport.pdf) now");
        assert_eq!(inline.text, "Look  now");
    }

    #[test]
    fn parses_task_list_checkboxes_nested_indent_footnotes_and_mermaid_fence() {
        let blocks = parse_blocks(
            "- [ ] first task\n- [x] done task\n  - [ ] nested task\n  - nested plain\n\n[^1]: Footnote body\n\n```mermaid\ngraph TD;\nA-->B;\n```",
        );
        assert!(
            matches!(&blocks[0], Block::ListItem { marker, indent: 0, text } if marker == "☐" && text == "first task")
        );
        assert!(
            matches!(&blocks[1], Block::ListItem { marker, indent: 0, text } if marker == "☑" && text == "done task")
        );
        assert!(
            matches!(&blocks[2], Block::ListItem { marker, indent: 2, text } if marker == "☐" && text == "nested task")
        );
        assert!(
            matches!(&blocks[3], Block::ListItem { marker, indent: 2, text } if marker == "-" && text == "nested plain")
        );
        assert!(
            matches!(&blocks[4], Block::Footnote { id, text } if id == "1" && text == "Footnote body")
        );
        assert!(
            matches!(&blocks[5], Block::Code { lang, code } if lang == "mermaid" && code.contains("A-->B"))
        );
    }

    #[test]
    fn raw_html_stays_literal_text_instead_of_executing_markup() {
        let blocks = parse_blocks("<script>alert(1)</script>\n\nText <b>bold</b>");
        assert!(
            matches!(&blocks[0], Block::Paragraph(text) if text.contains("<script>alert(1)</script>"))
        );
        let inline = parse_inline("Text <b>bold</b>");
        assert_eq!(inline.text, "Text <b>bold</b>");

        // Explicit deny-all HTML policy: no tag/attribute is trusted or executed.
        assert!(HTML_ALLOWED_TAGS.is_empty() && HTML_ALLOWED_ATTRS.is_empty());
        for forbidden in ["script", "img", "b", "svg"] {
            assert!(!HTML_ALLOWED_TAGS.contains(&forbidden));
        }
        for forbidden in ["onerror", "onload", "onclick"] {
            assert!(!HTML_ALLOWED_ATTRS.contains(&forbidden));
        }

        let xss = parse_blocks(
            "<img src=x onerror=alert(1)>\n\n<svg onload=alert(2)><script>x</script></svg>\n\n[click](javascript:alert(3)) [data](data:text/html,<script>alert(4)</script>)",
        );
        assert!(matches!(&xss[0], Block::Paragraph(text) if text.contains("onerror=alert(1)")));
        assert!(
            matches!(&xss[1], Block::Paragraph(text) if text.contains("<svg onload=alert(2)>"))
        );
        let inline = parse_inline(
            "[click](javascript:alert(3)) [data](data:text/html,<script>alert(4)</script>)",
        );
        assert!(
            inline.links.is_empty(),
            "javascript/data:text/html links must not become clickable: {:?}",
            inline.links
        );
        let blocks = parse_blocks("```mermaid\ngraph TD; A-->B;\n```");
        assert!(
            matches!(&blocks[0], Block::Code { lang, code } if lang == "mermaid" && code.contains("A-->B"))
        );
    }
}
