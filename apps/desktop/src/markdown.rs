//! Small Markdown reader for the Rune transcript: headings, paragraphs, lists, quotes, pipe
//! tables and fenced code (including an unterminated fence while a reply is still streaming),
//! plus inline emphasis/code spans. It is deliberately block-level and side-effect free so it
//! can be tested without Rune.

use std::cell::RefCell;

use rune_highlights::{Highlighter, Lang, Token};

use crate::media::{LinePart, split_media_line};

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

#[derive(Debug, Clone, Default)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<InlineSpan>,
    pub links: Vec<InlineLink>,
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
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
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

        // Standalone Markdown image line: `![alt](https://host/image.png)`.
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
            blocks.push(Block::ListItem {
                marker: marker.to_owned(),
                indent: indent.min(12),
                text: text.to_owned(),
            });
            index += 1;
            continue;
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
    let url = if let Some(after) = target.strip_prefix('<') {
        after.split_once('>')?.0.trim()
    } else {
        target.split_whitespace().next()?
    };
    if url.is_empty() || url.contains(['\n', '\r']) {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None;
    }
    Some((alt, url.to_owned()))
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
    let mut out = Inline::default();
    parse_inline_segment(source, InlineStyle::default(), &mut out, true);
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
        let mut next = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| matches!(c, '`' | '*' | '~' | '['))
            .map(|(offset, _)| offset)
            .unwrap_or(rest.len());
        let first_len = rest.chars().next().map(char::len_utf8).unwrap_or(0);
        if let Some(offset) = rest[first_len..].find("@url:") {
            next = next.min(first_len + offset);
        }
        push_styled(out, &rest[..next], style, autolink);
        rest = &rest[next..];
    }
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
    let raw = raw.trim().trim_matches(['<', '>']);
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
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
            vec![Block::Paragraph("![local](/tmp/a.png)".to_owned())]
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
}
