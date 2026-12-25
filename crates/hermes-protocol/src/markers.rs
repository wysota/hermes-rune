//! Recognition and normalisation of markers in durable gateway transcripts: user prompt rewrites
//! (image refs, attached context, routing notes), machine display kinds and async-result bodies.

use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedUserPrompt {
    pub text: String,
    /// Attachment labels shown below the user bubble (files/folders and images).
    pub attachments: Vec<String>,
    /// Media-store keys parallel to `attachments`; empty for non-image attachments.
    pub previews: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemMarker {
    Slash { command: String, output: String },
    Steer { text: String },
    Review { label: String, detail: String },
}

/// Parse `display_metadata` whether it arrived as an object or as JSON text (older projections).
pub fn metadata_object(metadata: Option<&Value>) -> Option<Value> {
    match metadata? {
        Value::Object(_) => metadata.cloned(),
        Value::String(raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object),
        _ => None,
    }
}

pub fn metadata_bool(metadata: Option<&Value>, key: &str) -> bool {
    metadata_object(metadata)
        .and_then(|object| object.get(key).and_then(Value::as_bool))
        .unwrap_or(false)
}

pub fn metadata_str(metadata: Option<&Value>, key: &str) -> Option<String> {
    metadata_object(metadata)
        .and_then(|object| object.get(key).and_then(Value::as_str).map(str::to_owned))
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub fn metadata_value(metadata: Option<&Value>, key: &str) -> Option<Value> {
    metadata_object(metadata).and_then(|object| object.get(key).cloned())
}

/// Image paths/URLs a successful `image_generate` tool result may be echoed as in prose.
/// Mirrors `generatedImageEchoSources` in the Desktop client.
pub fn generated_image_sources(result: Option<&Value>) -> Vec<String> {
    let Some(result) = result else {
        return Vec::new();
    };
    let parsed;
    let value = match result {
        Value::String(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(value @ Value::Object(_)) => {
                parsed = value;
                &parsed
            }
            _ => return Vec::new(),
        },
        Value::Object(_) => result,
        _ => return Vec::new(),
    };
    if value.get("success").and_then(Value::as_bool) == Some(false) {
        return Vec::new();
    }
    let mut sources = Vec::new();
    for key in ["host_image", "image", "agent_visible_image"] {
        if let Some(source) = value.get(key).and_then(Value::as_str).map(str::trim)
            && !source.is_empty()
            && !sources.iter().any(|existing| existing == source)
        {
            sources.push(source.to_owned());
        }
    }
    sources
}

/// Strip a generated image's prose echo (`![alt](source)`, `[label](#media:…)`, bare path) so
/// the image only appears in the tool slot.
pub fn strip_generated_image_echoes(text: &str, sources: &[String]) -> String {
    if text.is_empty() || sources.is_empty() {
        return text.to_owned();
    }
    let mut current = text.to_owned();
    for source in sources {
        current = strip_generated_source(&current, source);
    }
    current
}

fn strip_generated_source(text: &str, source: &str) -> String {
    let encoded = percent_encode_component(source);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(hit) = rest.find('!')
            && rest[hit..].starts_with("![")
            && let Some(end) = consume_markdown_image(&rest[hit..], source)
        {
            out.push_str(&rest[..hit]);
            rest = &rest[hit + end..];
            continue;
        }
        if let Some(hit) = rest.find('[')
            && let Some(end) = consume_media_link(&rest[hit..], &encoded, source)
        {
            out.push_str(&rest[..hit]);
            rest = &rest[hit + end..];
            continue;
        }
        if let Some(hit) = rest.find(source) {
            let before = rest[..hit].chars().next_back();
            let after = rest[hit + source.len()..].chars().next();
            let before_ok =
                before.is_none_or(|c| c.is_whitespace() || matches!(c, '[' | '{' | '('));
            let after_ok = after.is_none_or(|c| {
                c.is_whitespace() || matches!(c, ']' | '}' | '.' | ',' | '!' | '?')
            });
            if before_ok && after_ok {
                out.push_str(&rest[..hit]);
                rest = &rest[hit + source.len()..];
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn consume_markdown_image(text: &str, source: &str) -> Option<usize> {
    if !text.starts_with("![") {
        return None;
    }
    let label_end = text.find("](")?;
    if text[1..label_end].contains('\n') {
        return None;
    }
    let target_start = label_end + 2;
    let close = text[target_start..].find(')')? + target_start;
    let raw = text[target_start..close].trim();
    let raw = raw
        .strip_prefix('<')
        .and_then(|rest| rest.split_once('>').map(|(v, _)| v))
        .unwrap_or(raw);
    let target = raw.split_whitespace().next().unwrap_or(raw);
    if target == source {
        Some(close + 1)
    } else {
        None
    }
}

fn consume_media_link(text: &str, encoded: &str, source: &str) -> Option<usize> {
    if !text.starts_with('[') {
        return None;
    }
    let label_end = text.find("](")?;
    let target_start = label_end + 2;
    let close = text[target_start..].find(')')? + target_start;
    let href = text[target_start..close].trim();
    let decoded = href
        .strip_prefix("#media:")
        .map(percent_decode)
        .or_else(|| {
            href.strip_prefix("#preview/")
                .or_else(|| href.strip_prefix("#preview:"))
                .map(percent_decode)
        });
    if href == format!("#media:{encoded}") || decoded.as_deref() == Some(source) {
        Some(close + 1)
    } else {
        None
    }
}

fn percent_encode_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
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

/// What a durable transcript row's compaction scaffolding projects to for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactionProjection {
    /// Ordinary row, not a compaction handoff carrier.
    NotCompaction,
    /// Model-only compaction scaffolding (or a continuation marker) with nothing to paint.
    Hidden,
    /// The preserved live ask or prior tail content already present in a merged carrier.
    Visible(String),
}

/// Exact boundary the compressor writes between a compaction summary and the live content below it.
pub const COMPACTION_END_MARKER: &str =
    "--- END OF CONTEXT SUMMARY — respond to the message below, not the summary above ---";
const MERGED_PRIOR_CONTEXT_HEADER: &str = "[PRIOR CONTEXT — for reference only; not a new message]";
const MERGED_COMPACTION_DELIMITER: &str = "[END OF PRIOR CONTEXT — COMPACTION SUMMARY BELOW]";
const COMPACTION_PREFIX_MARKER: &str = "[CONTEXT COMPACTION";
const LEGACY_COMPACTION_PREFIX: &str = "[CONTEXT SUMMARY]:";
const COMPRESSION_CONTINUATION_MARKERS: [&str; 2] = [
    "Continue from the compressed conversation context above. This marker exists because no human user turn was available.",
    "Continue from the compressed conversation context above. This marker exists because the compacted transcript contained no preserved user turn.",
];

fn begins_compaction_summary(text: &str) -> bool {
    let head = text.trim_start();
    head.starts_with(COMPACTION_PREFIX_MARKER) || head.starts_with(LEGACY_COMPACTION_PREFIX)
}

fn is_compression_continuation_marker(text: &str) -> bool {
    let trimmed = text.trim();
    COMPRESSION_CONTINUATION_MARKERS.contains(&trimmed)
}

/// Mirror Hermes's display projection for compaction handoff carriers: drop the model-facing
/// `[CONTEXT COMPACTION — REFERENCE ONLY]` scaffold (and the legacy `[CONTEXT SUMMARY]:` form),
/// hide continuation markers, and keep only the prior tail / live user ask embedded in merged rows.
/// Mirrors `agent.compaction_display.project_compaction_message_for_display` and
/// `session_rules.turns._strip_context_summary_handoff_message`.
pub fn project_compaction_text(text: &str, compressed_summary_flag: bool) -> CompactionProjection {
    if is_compression_continuation_marker(text) {
        return CompactionProjection::Hidden;
    }
    if let Some(index) = text.find(MERGED_COMPACTION_DELIMITER) {
        let suffix = text[index + MERGED_COMPACTION_DELIMITER.len()..].trim_start();
        if compressed_summary_flag || begins_compaction_summary(suffix) {
            let mut prior = text[..index].trim();
            if let Some(rest) = prior.strip_prefix(MERGED_PRIOR_CONTEXT_HEADER) {
                prior = rest.trim_start();
            }
            return if prior.is_empty() {
                CompactionProjection::Hidden
            } else {
                CompactionProjection::Visible(prior.to_owned())
            };
        }
    }
    if !compressed_summary_flag && !begins_compaction_summary(text) {
        return CompactionProjection::NotCompaction;
    }
    if let Some(index) = text.find(COMPACTION_END_MARKER) {
        let remainder = text[index + COMPACTION_END_MARKER.len()..].trim();
        if !remainder.is_empty() {
            return CompactionProjection::Visible(remainder.to_owned());
        }
    }
    CompactionProjection::Hidden
}

/// A hidden row carries model-facing scaffolding, not a visible transcript entry.
pub fn hidden_user_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("[System:") || is_legacy_heartbeat(trimmed)
}

fn is_legacy_heartbeat(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("[Background process ") else {
        return false;
    };
    let Some((_, after)) = rest.split_once(" heartbeat #") else {
        return false;
    };
    !after.trim().is_empty() && after.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Extract a persisted user prompt's visible text and attachment refs. Mirrors the Desktop
/// hydration path: routing notes and warnings disappear, attached-context refs are hoisted,
/// persisted `@image:` / `[Image attached at:]` images become previews and a leading
/// `@file:`/`@folder:` block becomes attachment chips.
pub fn parse_user_prompt(text: &str) -> ParsedUserPrompt {
    let (text, embedded_images) = extract_embedded_data_images(text);
    let text = strip_discord_note(&text);
    let text = skill_invocation_text(&text).unwrap_or(text);
    let text = strip_steer_marker(&text).unwrap_or(text);
    let text = strip_context_warnings(&text);
    let text = apply_attached_context(&text);
    let (text, image_refs) = extract_image_refs(&text);
    let (text, attached_refs) = split_leading_attachment_refs(&text);

    let mut attachments = Vec::new();
    let mut previews = Vec::new();
    for image in embedded_images {
        attachments.push("attached image".to_owned());
        previews.push(image);
    }
    for reference in attached_refs {
        attachments.push(reference);
        previews.push(String::new());
    }
    for (label, preview) in image_refs {
        attachments.push(label);
        previews.push(preview);
    }
    ParsedUserPrompt {
        text: text.trim().to_owned(),
        attachments,
        previews,
    }
}

/// Project an expanded `/skill` scaffolding turn back onto the invocation the user typed
/// (`/work fix the leak`). Mirrors `apps/shared/src/skill-scaffold.ts`.
pub fn skill_invocation_text(text: &str) -> Option<String> {
    const INVOCATION_PREFIX: &str = "[IMPORTANT: The user has invoked the ";
    const SINGLE_MARKER: &str = "The full skill content is loaded below.]";
    const SINGLE_INSTRUCTION: &str =
        "The user has provided the following instruction alongside the skill invocation: ";
    const RUNTIME_NOTE: &str = "\n\n[Runtime note:";
    const BUNDLE_MARKER: &str = " skill bundle,";
    const BUNDLE_INSTRUCTION: &str = "\nUser instruction: ";
    const BUNDLE_SKILL_BLOCK: &str = "\n\n[Loaded as part of the ";

    let body = text.trim_start();
    let rest = body.strip_prefix(INVOCATION_PREFIX)?;
    let quote = rest.strip_prefix('"')?;
    let end = quote.find('"')?;
    let name = quote[..end].trim();
    if name.is_empty() {
        return None;
    }
    let label = if name.starts_with('/') {
        name.to_owned()
    } else {
        format!("/{name}")
    };
    let between = |marker: &str, end: &str, from_end: bool| -> String {
        let index = if from_end {
            body.rfind(marker)
        } else {
            body.find(marker)
        };
        let Some(index) = index else {
            return String::new();
        };
        let tail = &body[index + marker.len()..];
        let stop = tail.find(end).unwrap_or(tail.len());
        tail[..stop].trim().to_owned()
    };
    let instruction = if body.contains(BUNDLE_MARKER) {
        between(BUNDLE_INSTRUCTION, BUNDLE_SKILL_BLOCK, false)
    } else if body.contains(SINGLE_MARKER) {
        between(SINGLE_INSTRUCTION, RUNTIME_NOTE, true)
    } else {
        String::new()
    };
    if instruction.is_empty() {
        Some(label)
    } else {
        let collapsed = instruction.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(format!("{label} {collapsed}"))
    }
}

/// The user's own words inside a persisted mid-turn /steer marker, if present.
pub fn steer_marker_text(text: &str) -> Option<String> {
    const OPEN: &str = "[OUT-OF-BAND USER MESSAGE";
    const CLOSE: &str = "[/OUT-OF-BAND USER MESSAGE]";
    let start = text.find(OPEN)?;
    let after_open = text[start + OPEN.len()..]
        .find('\n')
        .map(|offset| start + OPEN.len() + offset + 1)?;
    let end = text[after_open..].find(CLOSE)? + after_open;
    let body = text[after_open..end].trim();
    (!body.is_empty()).then(|| body.to_owned())
}

fn strip_steer_marker(text: &str) -> Option<String> {
    steer_marker_text(text).or_else(|| {
        text.trim()
            .strip_prefix("steer:")
            .map(str::trim)
            .filter(|body| !body.is_empty())
            .map(str::to_owned)
    })
}

fn strip_discord_note(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = Vec::with_capacity(lines.len());
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("[Triggering message id: `") && trimmed.contains("discord tools.]") {
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn strip_context_warnings(text: &str) -> String {
    let mut kept = Vec::new();
    for line in text.lines() {
        if line.trim() == "--- Context Warnings ---" {
            break;
        }
        kept.push(line);
    }
    kept.join("\n")
}

fn apply_attached_context(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let Some(index) = lines
        .iter()
        .position(|line| line.trim() == "--- Attached Context ---")
    else {
        return text.to_owned();
    };
    let visible = lines[..index].join("\n").trim().to_owned();
    let attached = lines[index + 1..].join("\n");
    let refs = extract_context_refs(&attached);
    let missing: Vec<String> = refs
        .into_iter()
        .filter(|reference| !visible.contains(reference.as_str()))
        .collect();
    if missing.is_empty() {
        return visible;
    }
    if visible.is_empty() {
        missing.join("\n")
    } else {
        format!("{}\n\n{}", missing.join("\n"), visible)
    }
}

fn extract_context_refs(text: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'@' {
            index += 1;
            continue;
        }
        let rest = &text[index + 1..];
        let Some((kind, after_kind)) = rest.split_once(':') else {
            index += 1;
            continue;
        };
        if !matches!(
            kind,
            "file" | "folder" | "url" | "image" | "tool" | "terminal"
        ) {
            index += 1;
            continue;
        }
        let Some((_, value_len)) = parse_reference_value(after_kind, true) else {
            index += 1;
            continue;
        };
        let end = index + 1 + kind.len() + 1 + value_len;
        let reference = &text[index..end];
        if !refs.iter().any(|existing| existing == reference) {
            refs.push(reference.to_owned());
        }
        index = end;
    }
    refs
}

/// Lift bare or JSON-wrapped `data:image/...;base64,...` images out of prompt text. Mirrors
/// `extractEmbeddedImages` in the Desktop client.
pub fn extract_embedded_data_images(text: &str) -> (String, Vec<String>) {
    const PREFIX: &str = "data:image/";
    if !text.contains(PREFIX) {
        return (text.to_owned(), Vec::new());
    }
    let bytes = text.as_bytes();
    let mut images = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut append_cursor = 0usize;
    let mut search_cursor = 0usize;
    while let Some(relative) = text[search_cursor..].find(PREFIX) {
        let data_start = search_cursor + relative;
        let Some(data_end) = read_data_image_url(bytes, data_start) else {
            search_cursor = data_start + PREFIX.len();
            continue;
        };
        let line_start = text[..data_start]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let line_prefix = text[line_start..data_start].trim_start();
        if matches!(
            line_prefix,
            "@image:" | "@image:`" | "@image:\"" | "@image:'"
        ) {
            search_cursor = data_end;
            continue;
        }
        let url = &text[data_start..data_end];
        let (mut start, mut end) = (data_start, data_end);
        let open_search = data_start.saturating_sub(96);
        if let Some(prefix) = json_image_open(&text[open_search..data_start]) {
            let close_slice = &text[data_end..(data_end + 16).min(text.len())];
            if let Some(close_len) = json_image_close(close_slice) {
                start = open_search + prefix;
                end = data_end + close_len;
            }
        }
        out.push_str(&text[append_cursor..start]);
        images.push(url.to_owned());
        append_cursor = end;
        search_cursor = end;
    }
    if images.is_empty() {
        return (text.to_owned(), images);
    }
    out.push_str(&text[append_cursor..]);
    (out, images)
}

fn read_data_image_url(bytes: &[u8], start: usize) -> Option<usize> {
    let prefix = b"data:image/";
    if !bytes[start..].starts_with(prefix) {
        return None;
    }
    let mut cursor = start + prefix.len();
    let mime_start = cursor;
    while cursor < bytes.len()
        && (bytes[cursor].is_ascii_alphanumeric()
            || matches!(bytes[cursor], b'+' | b'-' | b'.' | b'_'))
    {
        cursor += 1;
    }
    if cursor == mime_start || !bytes[cursor..].starts_with(b";base64,") {
        return None;
    }
    cursor += b";base64,".len();
    let base64_start = cursor;
    while cursor < bytes.len()
        && (bytes[cursor].is_ascii_alphanumeric() || matches!(bytes[cursor], b'+' | b'/' | b'='))
    {
        cursor += 1;
    }
    if cursor - base64_start < 64 {
        return None;
    }
    Some(cursor)
}

fn json_image_open(prefix_text: &str) -> Option<usize> {
    const OPEN: &str = "{\"type\":\"image_url\",\"image_url\":{\"url\":\"";
    let trimmed_end = prefix_text.trim_end();
    if !trimmed_end.ends_with(OPEN) {
        return None;
    }
    Some(trimmed_end.len() - OPEN.len())
}

fn json_image_close(text: &str) -> Option<usize> {
    let trimmed = text.trim_start();
    if trimmed.starts_with("\"}}")
        || trimmed.starts_with("\"}\n}")
        || trimmed.starts_with("\"}\r\n}")
    {
        // Measure through the matching braces after the leading quote.
        let quote = text.find('"')?;
        let rest = &text[quote + 1..];
        let mut seen_braces = 0;
        for (offset, ch) in rest.char_indices() {
            if matches!(ch, '{' | '}') {
                seen_braces += 1;
            }
            if seen_braces == 2 {
                return Some(quote + 1 + offset + ch.len_utf8());
            }
        }
    }
    None
}

/// Parse a quoted/bare reference value at the start of `rest`, returning `(value, consumed)`.
fn parse_reference_value(rest: &str, stop_at_whitespace: bool) -> Option<(String, usize)> {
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
            after[..end].to_owned(),
            quote.len_utf8() + end + quote.len_utf8(),
        ));
    }
    let end = if stop_at_whitespace {
        rest.find(char::is_whitespace).unwrap_or(rest.len())
    } else {
        rest.len()
    };
    if end == 0 {
        return None;
    }
    let raw = &rest[..end];
    let trimmed = raw.trim_end_matches([',', '.', ';', '!', '?']);
    if trimmed.is_empty() {
        return None;
    }
    Some((trimmed.to_owned(), trimmed.len()))
}

fn normalize_image_ref(raw: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0];
        let last = bytes[trimmed.len() - 1];
        if (first == b'"' && last == b'"')
            || (first == b'\'' && last == b'\'')
            || (first == b'`' && last == b'`')
        {
            trimmed[1..trimmed.len() - 1].trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    unquoted
        .strip_prefix("file://")
        .unwrap_or(unquoted)
        .trim()
        .to_owned()
}

fn image_ref_label(reference: &str) -> String {
    if reference.starts_with("data:") {
        return "attached image".to_owned();
    }
    let without_query = reference.split(['?', '#']).next().unwrap_or(reference);
    without_query
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or("image")
        .to_owned()
}

fn extract_image_refs(text: &str) -> (String, Vec<(String, String)>) {
    let mut refs = Vec::new();
    let mut rest = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if let Some(value) = line.trim_start().strip_prefix("@image:") {
            let value = normalize_image_ref(value);
            if !value.is_empty() {
                let label = image_ref_label(&value);
                refs.push((label, value));
                continue;
            }
        }
        rest.push(line);
    }
    if !refs.is_empty() {
        let cleaned = rest
            .into_iter()
            .filter(|line| line.trim() != "[screenshot]")
            .collect::<Vec<_>>()
            .join("\n");
        return (cleaned.trim_end_matches('\n').to_owned(), refs);
    }

    let mut lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let mut screenshots = 0usize;
    while lines
        .last()
        .is_some_and(|line| line.trim() == "[screenshot]")
    {
        lines.pop();
        screenshots += 1;
    }
    let mut hints = Vec::new();
    while let Some(last) = lines.last() {
        let trimmed = last.trim();
        let Some(inner) = trimmed
            .strip_prefix("[Image attached at: ")
            .or_else(|| trimmed.strip_prefix("[Image attached: "))
        else {
            break;
        };
        let Some(path) = inner.strip_suffix(']') else {
            break;
        };
        let value = normalize_image_ref(path);
        if value.is_empty() {
            break;
        }
        hints.push(value);
        lines.pop();
    }
    if !hints.is_empty() && (screenshots == 0 || screenshots == hints.len()) {
        hints.reverse();
        let mut cleaned = lines.join("\n");
        while cleaned.ends_with('\n') {
            cleaned.pop();
        }
        let refs = hints
            .into_iter()
            .map(|value| (image_ref_label(&value), value))
            .collect();
        return (cleaned, refs);
    }
    (text.to_owned(), Vec::new())
}

fn split_leading_attachment_refs(text: &str) -> (String, Vec<String>) {
    let mut lines: Vec<&str> = text.trim_start().split('\n').collect();
    let mut refs = Vec::new();
    while let Some(first) = lines.first() {
        let line = first.trim_end();
        let Some((kind, rest)) = line.strip_prefix('@').and_then(|r| r.split_once(':')) else {
            break;
        };
        if !matches!(kind, "file" | "folder") {
            break;
        }
        let Some((value, consumed)) = parse_reference_value(rest, false) else {
            break;
        };
        if consumed != rest.len() && value.len() != rest.len() {
            break;
        }
        refs.push(value);
        lines.remove(0);
    }
    if refs.is_empty() {
        return (text.to_owned(), refs);
    }
    (lines.join("\n").trim().to_owned(), refs)
}

/// Parse markers in a system-role row: `slash:<cmd>\n<output>`, `steer:<text>`,
/// `review:<label>: <detail>`.
pub fn parse_system_marker(text: &str) -> Option<SystemMarker> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("slash:") {
        let (command, output) = rest.split_once('\n').unwrap_or((rest, ""));
        if !command.trim().is_empty() {
            return Some(SystemMarker::Slash {
                command: command.trim().to_owned(),
                output: output.trim().to_owned(),
            });
        }
    }
    if let Some(rest) = trimmed.strip_prefix("steer:")
        && !rest.trim().is_empty()
    {
        return Some(SystemMarker::Steer {
            text: rest.trim().to_owned(),
        });
    }
    if let Some(rest) = trimmed.strip_prefix("review:")
        && !rest.trim().is_empty()
    {
        let (label, detail) = rest.split_once(':').unwrap_or((rest, ""));
        return Some(SystemMarker::Review {
            label: label.trim().to_owned(),
            detail: detail.trim().to_owned(),
        });
    }
    None
}

/// Parse an inter-agent delivery notice on a user-role row.
pub fn parse_agent_message(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("[Message from agent '") {
        let (sender, body) = rest.split_once("']")?;
        let sender = sender.trim();
        if !sender.is_empty() && sender.len() <= 64 {
            return Some((sender.to_owned(), body.trim().to_owned()));
        }
    }
    let rest = trimmed.strip_prefix("Message from ")?;
    let (header, body) = rest.split_once(":")?;
    let header = header.trim();
    if header.is_empty() || header.len() > 80 || header.contains('\n') {
        return None;
    }
    let sender = header
        .strip_prefix('🤖')
        .map(str::trim)
        .unwrap_or(header)
        .split(" (")
        .next()
        .unwrap_or(header)
        .trim();
    if sender.is_empty() {
        return None;
    }
    Some((sender.to_owned(), body.trim().to_owned()))
}

/// Extract the user-facing report body from an async delegation / background completion envelope.
pub fn async_result_body(content: &str) -> Option<String> {
    let content = content.trim();
    if content.is_empty() {
        return None;
    }
    let mut bodies: Vec<String> = Vec::new();
    if content.starts_with("[IMPORTANT: ") {
        let blocks: Vec<&str> = content
            .split("\n\n[IMPORTANT: ")
            .map(|block| {
                block
                    .trim()
                    .strip_prefix("[IMPORTANT: ")
                    .or_else(|| block.trim().strip_prefix("[IMPORTANT:"))
                    .unwrap_or(block.trim())
                    .trim_end_matches(']')
                    .trim()
            })
            .filter(|block| !block.is_empty())
            .filter(|block| {
                let first = block.lines().next().unwrap_or("");
                let digits = first.chars().take_while(char::is_ascii_digit).count();
                !(digits > 0
                    && first[digits..].starts_with(" background process")
                    && first.contains("completed"))
            })
            .collect();
        bodies.extend(blocks.into_iter().map(str::to_owned));
    } else if content.starts_with("[ASYNC DELEGATION") {
        if content.starts_with("[ASYNC DELEGATION BATCH COMPLETE") {
            let mut current: Vec<&str> = Vec::new();
            let mut all: Vec<String> = Vec::new();
            let mut seen_header = false;
            for line in content.lines() {
                let trimmed = line.trim_start();
                let task_header = trimmed.starts_with("--- ")
                    && trimmed.contains(" TASK ")
                    && trimmed.ends_with("---");
                if task_header {
                    if seen_header && !current.is_empty() {
                        all.push(current.join("\n").trim().to_owned());
                    }
                    current.clear();
                    seen_header = true;
                    continue;
                }
                if !seen_header {
                    continue;
                }
                if !trimmed.starts_with("Full live transcript (complete tool/assistant trace):") {
                    current.push(line);
                }
            }
            if seen_header && !current.is_empty() {
                all.push(current.join("\n").trim().to_owned());
            }
            bodies.extend(all.into_iter().filter(|body| !body.is_empty()));
        } else if let Some(index) = content
            .lines()
            .position(|line| line == "--- RESULT ---" || line == "--- ERROR ---")
        {
            let body = content
                .lines()
                .skip(index + 1)
                .filter(|line| {
                    !line.starts_with("Full live transcript (complete tool/assistant trace):")
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !body.trim().is_empty() {
                bodies.push(body.trim().to_owned());
            }
        }
    } else if content.starts_with("Cron job ")
        && let Some(index) = content
            .lines()
            .position(|line| line == "--- JOB OUTPUT ---")
    {
        let body = content
            .lines()
            .skip(index + 1)
            .filter(|line| {
                !line.starts_with("Full live transcript (complete tool/assistant trace):")
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !body.trim().is_empty() {
            bodies.push(body.trim().to_owned());
        }
    }
    if bodies.is_empty() {
        None
    } else {
        Some(bodies.join("\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_generated_image_echoes_but_keeps_other_media() {
        let result = serde_json::json!({
            "success": true,
            "host_image": "/tmp/generated/cat.png",
            "image": "/sandbox/cat.png",
            "agent_visible_image": "/agent/cat.png"
        });
        let sources = generated_image_sources(Some(&result));
        assert_eq!(sources.len(), 3);
        let text = "Here it is ![cat](</tmp/generated/cat.png>) and [file](#media:%2Ftmp%2Fgenerated%2Fcat.png) and /tmp/generated/cat.png. Also MEDIA:/tmp/other.png stays.";
        let cleaned = strip_generated_image_echoes(text, &sources);
        assert!(!cleaned.contains("cat.png"), "{cleaned}");
        assert!(cleaned.contains("MEDIA:/tmp/other.png"));
        assert!(!strip_generated_image_echoes("x", &sources).contains("cat"));
        assert_eq!(
            generated_image_sources(Some(
                &serde_json::json!({"success": false, "image": "/x.png"})
            )),
            Vec::<String>::new()
        );
    }

    #[test]
    fn parses_attached_context_warnings_and_discord_notes() {
        let raw = "[Triggering message id: `42` — use as `message_id` for reply/react/pin via the discord tools.]\nLook at @file:a.txt and this.\n--- Attached Context ---\n@file:b.txt\n@url:`https://x.test`\n--- Context Warnings ---\nsecret warning";
        let parsed = parse_user_prompt(raw);
        assert_eq!(
            parsed.text,
            "@url:`https://x.test`\n\nLook at @file:a.txt and this."
        );
        assert_eq!(parsed.attachments, ["b.txt"]);
        assert_eq!(parsed.previews, [""]);
    }

    #[test]
    fn lifts_leading_file_refs_and_image_hints() {
        let raw = "@file:notes.txt\n@folder:src\n\nCaption\n\n[Image attached at: /tmp/cat.png]\n[screenshot]";
        let parsed = parse_user_prompt(raw);
        assert_eq!(parsed.text, "Caption");
        assert_eq!(parsed.attachments, ["notes.txt", "src", "cat.png"]);
        assert_eq!(parsed.previews, ["", "", "/tmp/cat.png"]);
    }

    #[test]
    fn lifts_embedded_data_images_from_prompts() {
        let data = format!("data:image/png;base64,{}", "A".repeat(120));
        let raw = format!(
            "describe this{{\"type\":\"image_url\",\"image_url\":{{\"url\":\"{data}\"}}}} thanks"
        );
        let parsed = parse_user_prompt(&raw);
        assert_eq!(parsed.text, "describe this thanks");
        assert_eq!(parsed.attachments, ["attached image"]);
        assert_eq!(parsed.previews, std::slice::from_ref(&data));
        let bare = parse_user_prompt(&format!("look {data} now"));
        assert_eq!(bare.text, "look  now");
        assert_eq!(bare.previews.len(), 1);
    }

    #[test]
    fn parses_agent_messages_and_system_markers() {
        assert_eq!(
            parse_agent_message("Message from 🤖 researcher (@res): hello"),
            Some(("researcher".to_owned(), "hello".to_owned()))
        );
        assert_eq!(
            parse_agent_message("[Message from agent 'ops'] done"),
            Some(("ops".to_owned(), "done".to_owned()))
        );
        assert_eq!(
            parse_system_marker("slash:/model\nmodel → x"),
            Some(SystemMarker::Slash {
                command: "/model".to_owned(),
                output: "model → x".to_owned()
            })
        );
        assert_eq!(
            parse_system_marker("steer: use tests"),
            Some(SystemMarker::Steer {
                text: "use tests".to_owned()
            })
        );
    }

    #[test]
    fn projects_skill_scaffolding_and_steer_markers() {
        let raw = "[IMPORTANT: The user has invoked the \"work\" skill, indicating they want you to follow its instructions.\nThe full skill content is loaded below.]\n\nBODY\n\n[Skill directory: /x]\n\nThe user has provided the following instruction alongside the skill invocation: fix the leak";
        let parsed = parse_user_prompt(raw);
        assert_eq!(parsed.text, "/work fix the leak");
        let bundle = "[IMPORTANT: The user has invoked the \"/clean /work\" stacked skill bundle, loading 2 skills together.]\n\nSkills loaded: clean, work\n\nUser instruction: ship it\n\n[Loaded as part of the stacked skill invocation \"clean\".]";
        assert_eq!(
            skill_invocation_text(bundle).as_deref(),
            Some("/clean /work ship it")
        );
        let steer = parse_user_prompt(
            "[OUT-OF-BAND USER MESSAGE — note]\nuse tests\n[/OUT-OF-BAND USER MESSAGE]",
        );
        assert_eq!(steer.text, "use tests");
    }

    #[test]
    fn batch_async_result_keeps_each_task_body() {
        let raw = "[ASYNC DELEGATION BATCH COMPLETE: 2 tasks]\n--- ✓ TASK 1/2: first  (status=done) ---\nFirst body\n--- ✗ TASK 2/2: second  (status=failed) ---\nSecond body\nFull live transcript (complete tool/assistant trace): /tmp/x\n";
        assert_eq!(
            async_result_body(raw).as_deref(),
            Some("First body\n\nSecond body")
        );
    }

    #[test]
    fn extracts_async_delegation_bodies() {
        let single = "[ASYNC DELEGATION COMPLETE: task]\n--- RESULT ---\nAll done\nFull live transcript (complete tool/assistant trace): /tmp/x\n";
        assert_eq!(async_result_body(single).as_deref(), Some("All done"));
        let cron = "Cron job daily ran\n--- JOB OUTPUT ---\nReport body";
        assert_eq!(async_result_body(cron).as_deref(), Some("Report body"));
    }
}
