//! Inline `MEDIA:` delivery: parse media directives out of assistant text, fetch the referenced
//! gateway-host files, and keep decoded images in a Rune `ImageCache` for the transcript.

use std::collections::HashMap;
use std::sync::Arc;

use rune::{Image, ImageCache, Waker};

/// Upper bound mirrored by the protocol fetch helper for a single rendered media file.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "svgz", "avif", "ico",
];

/// Extensions the Hermes `MEDIA:` convention recognises as deliverable files (used to find the
/// end of an unquoted path that contains spaces).
const DELIVERABLE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tiff", "svg", "svgz", "avif", "ico", "mp4", "mov",
    "avi", "mkv", "webm", "3gp", "mp3", "m2a", "wav", "ogg", "opus", "flac", "m4a", "aac", "aiff",
    "aif", "wma", "pdf", "docx", "doc", "odt", "rtf", "txt", "md", "markdown", "epub", "xlsx",
    "xls", "ods", "csv", "tsv", "json", "xml", "yaml", "yml", "kmz", "kml", "geojson", "gpx",
    "pptx", "ppt", "odp", "key", "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "apk", "ipa",
    "html", "htm",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinePart {
    Text(String),
    Media(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    File,
}

/// Maximum size for one in-memory composer attachment before it is rejected locally.
pub const MAX_ATTACHMENT_BYTES: usize = 100 * 1024 * 1024;

/// Local attachment policy checked before upload: size limit, optional extension allowlist and
/// profile scope ACL. Defaults are permissive for ordinary files but reject empty/path-traversal
/// names and oversized payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentPolicy {
    pub max_bytes: usize,
    pub allowed_extensions: Option<Vec<String>>,
    pub profile: Option<String>,
}

impl Default for AttachmentPolicy {
    fn default() -> Self {
        Self {
            max_bytes: MAX_ATTACHMENT_BYTES,
            allowed_extensions: None,
            profile: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachmentPolicyError {
    EmptyName,
    PathTraversal,
    TooLarge { bytes: usize, max: usize },
    ExtensionNotAllowed(String),
    WrongProfile(String),
    UnsafeSource(String),
}

impl std::fmt::Display for AttachmentPolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => write!(f, "attachment name is empty"),
            Self::PathTraversal => write!(f, "attachment name may not contain path components"),
            Self::TooLarge { bytes, max } => {
                write!(f, "attachment is too large ({bytes} bytes; max {max})")
            }
            Self::ExtensionNotAllowed(ext) => {
                write!(f, "attachment extension `.{ext}` is not allowed by policy")
            }
            Self::WrongProfile(profile) => {
                write!(
                    f,
                    "attachment belongs to profile `{profile}` and cannot be used here"
                )
            }
            Self::UnsafeSource(reason) => write!(f, "media source rejected: {reason}"),
        }
    }
}

impl AttachmentPolicy {
    pub fn validate(
        &self,
        name: &str,
        bytes: usize,
        profile: Option<&str>,
    ) -> Result<(), AttachmentPolicyError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(AttachmentPolicyError::EmptyName);
        }
        if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
            return Err(AttachmentPolicyError::PathTraversal);
        }
        if bytes > self.max_bytes {
            return Err(AttachmentPolicyError::TooLarge {
                bytes,
                max: self.max_bytes,
            });
        }
        if let Some(expected) = self.profile.as_deref()
            && profile.is_some_and(|actual| !actual.eq_ignore_ascii_case(expected))
        {
            return Err(AttachmentPolicyError::WrongProfile(
                profile.unwrap_or_default().to_owned(),
            ));
        }
        if let Some(allowed) = &self.allowed_extensions {
            let ext = extension(name).unwrap_or_default();
            if !allowed.iter().any(|item| item.eq_ignore_ascii_case(&ext)) {
                return Err(AttachmentPolicyError::ExtensionNotAllowed(ext));
            }
        }
        Ok(())
    }

    /// Validate a `MEDIA:`/image source before it enters the media cache or is fetched from the
    /// gateway. Rejects empty/control-character sources, traversal components and executable
    /// schemes; local absolute paths, data:image and http(s) URLs remain allowed.
    pub fn validate_media_source(&self, source: &str) -> Result<(), AttachmentPolicyError> {
        let source = source.trim();
        if source.is_empty() {
            return Err(AttachmentPolicyError::UnsafeSource(
                "source is empty".to_owned(),
            ));
        }
        if source.chars().any(|c| c.is_control()) {
            return Err(AttachmentPolicyError::UnsafeSource(
                "source contains control characters".to_owned(),
            ));
        }
        let lower = source.to_ascii_lowercase();
        for scheme in [
            "javascript:",
            "vbscript:",
            "data:text/html",
            "data:image/svg+xml",
        ] {
            if lower.starts_with(scheme) {
                return Err(AttachmentPolicyError::UnsafeSource(format!(
                    "scheme or type `{scheme}` is not allowed"
                )));
            }
        }
        for part in source.split(['/', '\\']) {
            if part == ".." {
                return Err(AttachmentPolicyError::UnsafeSource(
                    "path traversal component `..` is not allowed".to_owned(),
                ));
            }
        }
        if let Some(allowed) = self.allowed_extensions.as_ref()
            && (lower.starts_with("http://") || lower.starts_with("https://"))
            && let Some(ext) = extension(source)
            && !ext.is_empty()
            && !allowed.iter().any(|item| item.eq_ignore_ascii_case(&ext))
        {
            return Err(AttachmentPolicyError::ExtensionNotAllowed(ext));
        }
        Ok(())
    }
}

/// Maximum accepted artifact source string length before any fetch/load attempt.
pub const MAX_ARTIFACT_SOURCE_BYTES: usize = 2_048;
/// Maximum accepted embedded `data:` image URL length for session artifacts.
pub const MAX_ARTIFACT_DATA_URL_BYTES: usize = 8 * 1024 * 1024;

/// Safe validation failure for one session artifact source. Messages are static and never echo
/// the rejected source/path/content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactSourceError {
    Empty,
    TooLong,
    DataTooLarge,
    UnsupportedScheme,
    UnsupportedDataType,
    Unsafe(String),
}

impl std::fmt::Display for ArtifactSourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("Artifact source is empty."),
            Self::TooLong => f.write_str("Artifact source path is too long."),
            Self::DataTooLarge => f.write_str("Embedded artifact image data is too large."),
            Self::UnsupportedScheme => {
                f.write_str("Artifact source scheme is not supported for preview or download.")
            }
            Self::UnsupportedDataType => {
                f.write_str("Embedded artifact type is not a supported safe image.")
            }
            Self::Unsafe(reason) => write!(f, "Unsafe artifact source: {reason}"),
        }
    }
}

impl std::error::Error for ArtifactSourceError {}

/// Validate and normalize a session artifact source before preview or download. Accepts local
/// paths, `http(s)` URLs, `attachment:` preview keys and embedded PNG/JPEG/GIF/WebP `data:` images;
/// rejects unknown schemes, `..` traversal/control characters (via [`AttachmentPolicy`]), empty or
/// oversized sources and unsafe embedded types. Embedded SVG/HTML/other data is never accepted.
pub fn validate_artifact_source(source: &str) -> Result<String, ArtifactSourceError> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(ArtifactSourceError::Empty);
    }
    let normalized = normalize_source(trimmed);
    if normalized.is_empty() {
        return Err(ArtifactSourceError::Empty);
    }
    let lower = normalized.to_ascii_lowercase();
    if let Some(data_tail) = lower.strip_prefix("data:") {
        if normalized.len() > MAX_ARTIFACT_DATA_URL_BYTES {
            return Err(ArtifactSourceError::DataTooLarge);
        }
        let mime = data_tail.split([',', ';']).next().unwrap_or_default();
        let allowed = matches!(
            mime,
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
        );
        if !allowed {
            return Err(ArtifactSourceError::UnsupportedDataType);
        }
    } else if trimmed.len() > MAX_ARTIFACT_SOURCE_BYTES {
        return Err(ArtifactSourceError::TooLong);
    } else if let Some(colon) = lower.find(':') {
        let scheme = &lower[..colon];
        if colon > 0
            && scheme
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
            && scheme.len() > 1
            && !matches!(scheme, "http" | "https" | "attachment")
        {
            return Err(ArtifactSourceError::UnsupportedScheme);
        }
    }
    AttachmentPolicy::default()
        .validate_media_source(&normalized)
        .map_err(|error| ArtifactSourceError::Unsafe(error.to_string()))?;
    Ok(normalized)
}

pub fn extension(path: &str) -> Option<String> {
    let without_query = path.split(['?', '#']).next().unwrap_or(path);
    let name = without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(without_query);
    let dot = name.rfind('.')?;
    if dot + 1 >= name.len() {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

pub fn media_kind(path: &str) -> MediaKind {
    match extension(path).as_deref() {
        Some(ext) if IMAGE_EXTENSIONS.contains(&ext) => MediaKind::Image,
        _ => MediaKind::File,
    }
}

pub fn is_image_path(path: &str) -> bool {
    media_kind(path) == MediaKind::Image
}

pub fn is_audio_path(path: &str) -> bool {
    matches!(
        extension(path).as_deref(),
        Some("mp3" | "wav" | "ogg" | "opus" | "flac" | "m4a" | "aac" | "aiff" | "wma")
    )
}

pub fn is_video_path(path: &str) -> bool {
    matches!(
        extension(path).as_deref(),
        Some("mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v")
    )
}

/// MIME type of image bytes the gateway's attachment admission accepts, sniffed from magic bytes.
pub fn image_mime_for_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

pub fn is_supported_image_bytes(bytes: &[u8]) -> bool {
    image_mime_for_bytes(bytes).is_some()
}

pub fn is_external_url(source: &str) -> bool {
    let lower = source.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub fn display_name(path: &str) -> String {
    let trimmed = path.trim().trim_matches(['"', '\'', '`']);
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let name = without_query
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(without_query);
    if name.is_empty() {
        "media file".to_owned()
    } else {
        name.to_owned()
    }
}

/// Normalise a `MEDIA:` source path for the gateway/local readers.
pub fn normalize_source(path: &str) -> String {
    let trimmed = path.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn has_media_tag(line: &str) -> bool {
    line.contains("MEDIA:")
}

fn trim_wrappers(value: &str) -> &str {
    value.trim_matches(|c: char| matches!(c, ' ' | '\t' | '"' | '\'' | '`' | '*' | '_' | '<' | '>'))
}

fn is_extension_boundary(rest: &str) -> bool {
    match rest.chars().next() {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || matches!(
                    c,
                    '*' | '_'
                        | '`'
                        | '"'
                        | '\''
                        | '<'
                        | '>'
                        | ','
                        | ';'
                        | ')'
                        | ']'
                        | '}'
                        | '，'
                        | '。'
                        | '）'
                        | '、'
                )
        }
    }
}

fn looks_like_media_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.contains(['/', '\\', '~', '.']) || trimmed.contains("://")
}

fn parse_unquoted_path(rest: &str) -> (String, &str) {
    let trimmed = rest.trim_start();
    // Quoted, backtick-wrapped or angle-wrapped paths keep spaces verbatim.
    for open in ['"', '`', '<'] {
        if let Some(body) = trimmed.strip_prefix(open) {
            let close = if open == '<' { '>' } else { open };
            if let Some(end) = body.find(close) {
                let path = body[..end].trim().to_owned();
                let mut after = &body[end + 1..];
                after = after.trim_start_matches(['*', '_', '`']);
                if !path.is_empty() {
                    return (path, after);
                }
            }
        }
    }

    // Find the first known deliverable extension followed by a delimiter; this recovers paths
    // with interior spaces (`MEDIA:/tmp/My Report.pdf — done`) and stops before trailing prose.
    let mut offset = 0usize;
    while let Some(dot) = trimmed[offset..].find('.') {
        let dot_index = offset + dot;
        let ext_start = dot_index + 1;
        let Some(ext_end_rel) = trimmed[ext_start..].find(|c: char| !c.is_ascii_alphanumeric())
        else {
            let ext = &trimmed[ext_start..];
            if DELIVERABLE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()) {
                let path = trim_wrappers(trimmed).to_owned();
                return (path, "");
            }
            break;
        };
        let ext_end = ext_start + ext_end_rel;
        let ext = trimmed[ext_start..ext_end].to_ascii_lowercase();
        if DELIVERABLE_EXTENSIONS.contains(&ext.as_str())
            && is_extension_boundary(&trimmed[ext_end..])
            && dot_index > 0
        {
            let path = trim_wrappers(&trimmed[..ext_end]).to_owned();
            let mut after = &trimmed[ext_end..];
            after = after.trim_start_matches(['*', '_', '`']);
            if !path.is_empty() {
                return (path, after);
            }
        }
        offset = ext_end.max(dot_index + 1);
        if offset >= trimmed.len() {
            break;
        }
    }

    // Fallback: a whitespace-bounded token without a known extension.
    let end = trimmed
        .find(|c: char| c.is_whitespace())
        .unwrap_or(trimmed.len());
    let path = trim_wrappers(&trimmed[..end]).to_owned();
    let mut after = &trimmed[end..];
    after = after.trim_start_matches(['*', '_', '`']);
    (path, after)
}

/// Split one line of assistant text into prose and `MEDIA:` directives. Returns `None` when the
/// line has no directive.
pub fn split_media_line(line: &str) -> Option<Vec<LinePart>> {
    if !has_media_tag(line) {
        return None;
    }
    let mut parts = Vec::new();
    let mut rest = line;
    loop {
        let Some(index) = rest.find("MEDIA:") else {
            let tail = rest.trim();
            if !tail.is_empty() {
                parts.push(LinePart::Text(tail.to_owned()));
            }
            break;
        };
        let after_colon = &rest[index + 6..];
        let (path, suffix) = parse_unquoted_path(after_colon);
        if !looks_like_media_path(&path) {
            parts.push(LinePart::Text(rest.trim().to_owned()));
            break;
        }
        let prefix = rest[..index].trim_end();
        let prefix = prefix.trim_end_matches(['*', '_', '`']).trim_end();
        if !prefix.is_empty() {
            parts.push(LinePart::Text(prefix.to_owned()));
        }
        parts.push(LinePart::Media(normalize_source(&path)));
        rest = suffix;
    }
    if parts.is_empty() { None } else { Some(parts) }
}

pub enum MediaStatus {
    Loading,
    Ready(Image),
    Failed(String),
}

pub struct MediaEntry {
    pub status: MediaStatus,
}

/// Separator used only inside internal cache keys (never shown in UI).
const MEDIA_SCOPE_SEP: char = '\u{1f}';
const MEDIA_SCOPE_PREFIX: &str = "media-scope:";

/// True for sources that do not belong to a gateway profile and must stay keyed by their raw
/// identifier: composer/pasted attachments, inline data URLs, blob/file URLs and external HTTP(S)
/// images (the same URL is deliberately shared across profiles/local previews).
pub fn is_local_media_source(source: &str) -> bool {
    let source = source.trim();
    source.starts_with("attachment:")
        || source.starts_with("data:")
        || source.starts_with("blob:")
        || source.starts_with("file://")
        || is_external_url(source)
}

/// Cache key for one media source in the given profile/connection-instance scope. Local sources
/// stay raw; gateway-host paths include the profile and (when known) the live registry instance
/// so the same path in two profiles/sockets can never overwrite another image. The default/demo
/// unconnected profile keeps raw keys for deterministic fixture compatibility.
pub fn media_cache_key(source: &str, profile: Option<&str>, instance: Option<u64>) -> String {
    let source = source.trim();
    if is_local_media_source(source) {
        return source.to_owned();
    }
    let profile = profile
        .map(str::trim)
        .filter(|profile| !profile.is_empty())
        .unwrap_or("default");
    match instance.filter(|instance| *instance > 0) {
        Some(instance) => format!(
            "{MEDIA_SCOPE_PREFIX}{profile}{MEDIA_SCOPE_SEP}{instance}{MEDIA_SCOPE_SEP}{source}"
        ),
        None if profile != "default" => {
            format!("{MEDIA_SCOPE_PREFIX}{profile}{MEDIA_SCOPE_SEP}0{MEDIA_SCOPE_SEP}{source}")
        }
        None => source.to_owned(),
    }
}

#[derive(Default)]
pub struct MediaStore {
    cache: Option<ImageCache>,
    items: HashMap<String, MediaEntry>,
    bytes: HashMap<String, Arc<[u8]>>,
    generation: u64,
}

impl MediaStore {
    /// Called once by Rune's app setup; the cache wakes the window when an image finishes
    /// decoding on its worker thread.
    pub fn attach_waker(&mut self, waker: Waker) {
        if self.cache.is_none() {
            self.cache = Some(ImageCache::new(waker));
        }
    }

    fn ensure_cache(&mut self) -> &ImageCache {
        if self.cache.is_none() {
            self.cache = Some(ImageCache::new(Arc::new(|| {})));
        }
        self.cache.as_ref().expect("cache inserted above")
    }

    pub fn get(&self, source: &str) -> Option<&MediaEntry> {
        self.items.get(source)
    }

    pub fn contains(&self, source: &str) -> bool {
        self.items.contains_key(source)
    }

    fn latest_scoped_for_profile(&self, profile: &str, source: &str) -> Option<&MediaEntry> {
        let prefix = format!("{MEDIA_SCOPE_PREFIX}{profile}{MEDIA_SCOPE_SEP}");
        let suffix = format!("{MEDIA_SCOPE_SEP}{source}");
        let mut best: Option<(u64, &MediaEntry)> = None;
        for (key, entry) in &self.items {
            let Some(instance) = key
                .strip_prefix(&prefix)
                .and_then(|rest| rest.strip_suffix(&suffix))
                .and_then(|instance| instance.parse::<u64>().ok())
            else {
                continue;
            };
            if best.is_none_or(|(best_instance, _)| instance >= best_instance) {
                best = Some((instance, entry));
            }
        }
        best.map(|(_, entry)| entry)
    }

    /// Profile/instance-aware lookup. Exact live-instance scope wins; when disconnected (no live
    /// instance) the newest scoped entry for that profile is reused; raw keys are used for local
    /// sources and default/demo fixtures.
    pub fn get_scoped(
        &self,
        profile: Option<&str>,
        instance: Option<u64>,
        source: &str,
    ) -> Option<&MediaEntry> {
        let source = source.trim();
        if is_local_media_source(source) {
            return self.items.get(source);
        }
        let profile = profile
            .map(str::trim)
            .filter(|profile| !profile.is_empty())
            .unwrap_or("default");
        if let Some(instance) = instance.filter(|instance| *instance > 0) {
            let key = media_cache_key(source, Some(profile), Some(instance));
            return self.items.get(&key);
        }
        if let Some(entry) = self.latest_scoped_for_profile(profile, source) {
            return Some(entry);
        }
        self.items.get(source)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn remove(&mut self, source: &str) {
        self.generation = self.generation.wrapping_add(1);
        self.items.remove(source);
        self.bytes.remove(source);
    }

    /// Original downloaded bytes for a ready media image, used by the transcript download action.
    pub fn image_bytes(&self, source: &str) -> Option<Arc<[u8]>> {
        self.bytes.get(source).cloned()
    }

    /// Bump the store generation when an image decode/failure wake arrives so view memos rebuild.
    pub fn note_decode(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Fingerprint of the store contents plus each ready image's decoded state. ImageCache
    /// decodes asynchronously after [`Self::insert_ready`], so view memos must include this
    /// (recomputed during the wake-triggered view rebuild) to replace a loading placeholder with
    /// the decoded image without requiring a transcript remount.
    pub fn render_generation(&self) -> u64 {
        let mut hash = self.generation;
        let mut mix = |value: u64| {
            hash ^= value
                .wrapping_add(0x9e37_79b9_7f4a_7c15)
                .wrapping_add(hash << 6)
                .wrapping_add(hash >> 2);
        };
        let mut keys: Vec<&String> = self.items.keys().collect();
        keys.sort();
        for source in keys {
            for byte in source.as_bytes() {
                mix(u64::from(*byte));
            }
            match &self.items[source].status {
                MediaStatus::Loading => mix(1),
                MediaStatus::Failed(message) => {
                    mix(2);
                    for byte in message.as_bytes() {
                        mix(u64::from(*byte));
                    }
                }
                MediaStatus::Ready(image) => {
                    mix(3);
                    mix(u64::from(image.is_ready()));
                    let size = image.size().unwrap_or([0, 0]);
                    mix(u64::from(size[0]) | (u64::from(size[1]) << 32));
                    let intrinsic = image
                        .intrinsic_size()
                        .map(|[width, height]| {
                            u64::from(width.to_bits()) | (u64::from(height.to_bits()) << 32)
                        })
                        .unwrap_or(0);
                    mix(intrinsic);
                    mix(image.decoded_bytes() as u64);
                }
            }
        }
        hash
    }

    pub fn mark_loading(&mut self, source: &str) {
        self.generation = self.generation.wrapping_add(1);
        self.items.entry(source.to_owned()).or_insert(MediaEntry {
            status: MediaStatus::Loading,
        });
    }

    pub fn insert_ready(&mut self, source: &str, bytes: impl Into<Arc<[u8]>>) {
        self.generation = self.generation.wrapping_add(1);
        let bytes: Arc<[u8]> = bytes.into();
        let image = self.ensure_cache().load(bytes.clone());
        self.bytes.insert(source.to_owned(), bytes);
        self.items.insert(
            source.to_owned(),
            MediaEntry {
                status: MediaStatus::Ready(image),
            },
        );
    }

    pub fn insert_failed(&mut self, source: &str, message: String) {
        self.generation = self.generation.wrapping_add(1);
        self.bytes.remove(source);
        self.items.insert(
            source.to_owned(),
            MediaEntry {
                status: MediaStatus::Failed(message),
            },
        );
    }

    /// Load inline fixture bytes synchronously for deterministic demo scenes and headless tests.
    pub fn preload_fixture(&mut self, source: &str, bytes: &[u8]) {
        self.generation = self.generation.wrapping_add(1);
        let cache = ImageCache::new(Arc::new(|| {}));
        let bytes: Arc<[u8]> = Arc::from(bytes);
        let image = cache.load(bytes.clone());
        let _ = image.wait();
        self.cache = Some(cache);
        self.bytes.insert(source.to_owned(), bytes);
        self.items.insert(
            source.to_owned(),
            MediaEntry {
                status: MediaStatus::Ready(image),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_supported_image_bytes_by_magic() {
        assert_eq!(
            image_mime_for_bytes(include_bytes!("../../../fixtures/demo-cat.png")),
            Some("image/png")
        );
        assert_eq!(
            image_mime_for_bytes(&[0xff, 0xd8, 0xff, 0xe0]),
            Some("image/jpeg")
        );
        assert_eq!(image_mime_for_bytes(b"GIF89a..."), Some("image/gif"));
        assert_eq!(image_mime_for_bytes(b"RIFF1234WEBP"), Some("image/webp"));
        assert_eq!(image_mime_for_bytes(b"not an image"), None);
        assert!(is_supported_image_bytes(include_bytes!(
            "../../../fixtures/demo-cat.png"
        )));
    }

    #[test]
    fn media_cache_key_scopes_gateway_paths_by_profile_and_instance_but_keeps_local_sources() {
        assert_eq!(
            media_cache_key("/tmp/shared.png", Some("alpha"), Some(7)),
            media_cache_key("/tmp/shared.png", Some("alpha"), Some(7))
        );
        assert_ne!(
            media_cache_key("/tmp/shared.png", Some("alpha"), Some(7)),
            media_cache_key("/tmp/shared.png", Some("beta"), Some(7))
        );
        assert_ne!(
            media_cache_key("/tmp/shared.png", Some("alpha"), Some(7)),
            media_cache_key("/tmp/shared.png", Some("alpha"), Some(8))
        );
        for local in [
            "attachment:7",
            "data:image/png;base64,AAAA",
            "https://example.test/cat.png?x=1",
            "blob:123",
            "file:///tmp/cat.png",
        ] {
            assert_eq!(
                media_cache_key(local, Some("alpha"), Some(7)),
                local,
                "local source must stay raw: {local}"
            );
        }
        assert_eq!(
            media_cache_key("/tmp/demo.png", Some("default"), None),
            "/tmp/demo.png",
            "default/demo unconnected fixtures keep their raw identifiers"
        );
        assert_ne!(
            media_cache_key("/tmp/shared.png", Some("alpha"), None),
            media_cache_key("/tmp/shared.png", Some("beta"), None),
            "named profiles stay isolated even before a live instance exists"
        );
    }

    #[test]
    fn media_store_lookup_is_scoped_and_keeps_instances_and_local_sources_isolated() {
        let fixture = include_bytes!("../../../fixtures/demo-cat.png");
        let mut bytes_a = fixture.to_vec();
        bytes_a.push(0);
        let mut bytes_b = fixture.to_vec();
        bytes_b.extend_from_slice(b"beta-extra");
        let key_a = media_cache_key("/tmp/shared.png", Some("alpha"), Some(7));
        let key_b = media_cache_key("/tmp/shared.png", Some("beta"), Some(8));
        let mut store = MediaStore::default();
        assert!(
            store
                .get_scoped(Some("alpha"), Some(7), "/tmp/shared.png")
                .is_none()
        );
        store.insert_ready(&key_a, bytes_a.clone());
        store.insert_ready(&key_b, bytes_b.clone());
        store.insert_ready("attachment:7", fixture.as_slice());
        assert_eq!(
            store.image_bytes(&key_a).unwrap().as_ref(),
            bytes_a.as_slice()
        );
        assert_eq!(
            store.image_bytes(&key_b).unwrap().as_ref(),
            bytes_b.as_slice()
        );
        assert!(matches!(
            store.get_scoped(Some("alpha"), Some(7), "/tmp/shared.png"),
            Some(MediaEntry {
                status: MediaStatus::Ready(_)
            })
        ));
        assert!(matches!(
            store.get_scoped(Some("beta"), Some(8), "/tmp/shared.png"),
            Some(MediaEntry {
                status: MediaStatus::Ready(_)
            })
        ));
        assert!(
            store
                .get_scoped(Some("alpha"), Some(9), "/tmp/shared.png")
                .is_none(),
            "a new connection instance must not reuse another instance's image"
        );
        // Without a live instance (disconnected), the newest scoped entry for that profile is
        // still available; local sources remain raw and shared.
        let key_a_two = media_cache_key("/tmp/shared.png", Some("alpha"), Some(10));
        store.insert_ready(&key_a_two, bytes_b.clone());
        assert_eq!(
            store.image_bytes(&key_a_two).unwrap().as_ref().len(),
            bytes_b.len()
        );
        assert!(
            store
                .get_scoped(Some("alpha"), None, "/tmp/shared.png")
                .is_some()
        );
        assert!(matches!(
            store.get_scoped(Some("beta"), Some(8), "attachment:7"),
            Some(MediaEntry {
                status: MediaStatus::Ready(_)
            })
        ));
        assert!(
            store
                .get_scoped(Some("beta"), Some(8), "attachment:7")
                .is_some()
        );
        assert!(
            store
                .get_scoped(Some("alpha"), Some(7), "attachment:missing")
                .is_none()
        );
    }

    #[test]
    fn render_generation_tracks_async_decode_completion() {
        let mut store = MediaStore::default();
        store.insert_ready(
            "/tmp/render-generation-test.png",
            include_bytes!("../../../fixtures/demo-cat.png").as_slice(),
        );
        let before = store.render_generation();
        let was_pending = match store.get("/tmp/render-generation-test.png") {
            Some(MediaEntry {
                status: MediaStatus::Ready(image),
            }) => {
                let pending = !image.is_ready();
                if pending {
                    let _ = image.wait();
                }
                pending
            }
            _ => panic!("expected a ready image entry"),
        };
        let after = store.render_generation();
        assert_eq!(after, store.render_generation(), "stable at rest");
        if was_pending {
            assert_ne!(
                before, after,
                "decode completion must invalidate memoized placeholders"
            );
        }
    }

    #[test]
    fn parses_standalone_quoted_and_inline_media_directives() {
        assert_eq!(
            split_media_line("MEDIA:/home/wysota/.hermes/cache/scratch/cat.jpg"),
            Some(vec![LinePart::Media(
                "/home/wysota/.hermes/cache/scratch/cat.jpg".to_owned()
            )])
        );
        assert_eq!(
            split_media_line("**MEDIA:/tmp/plot.png**"),
            Some(vec![LinePart::Media("/tmp/plot.png".to_owned())])
        );
        assert_eq!(
            split_media_line("MEDIA:\"/tmp/generated/demo clip.mp4\""),
            Some(vec![LinePart::Media(
                "/tmp/generated/demo clip.mp4".to_owned()
            )])
        );
        assert_eq!(
            split_media_line("MEDIA:/tmp/My Report.pdf — done"),
            Some(vec![
                LinePart::Media("/tmp/My Report.pdf".to_owned()),
                LinePart::Text("— done".to_owned()),
            ])
        );
        assert_eq!(
            split_media_line("Here: MEDIA:/tmp/a.png enjoy"),
            Some(vec![
                LinePart::Text("Here:".to_owned()),
                LinePart::Media("/tmp/a.png".to_owned()),
                LinePart::Text("enjoy".to_owned()),
            ])
        );
        assert_eq!(
            split_media_line("MEDIA:/tmp/AI Brain/report.pdf"),
            Some(vec![LinePart::Media("/tmp/AI Brain/report.pdf".to_owned())])
        );
        assert_eq!(
            split_media_line("Workbook ready. MEDIA:C:\\Users\\Example\\report.xlsx"),
            Some(vec![
                LinePart::Text("Workbook ready.".to_owned()),
                LinePart::Media("C:\\Users\\Example\\report.xlsx".to_owned()),
            ])
        );
    }

    #[test]
    fn leaves_prose_mentions_and_code_examples_alone() {
        assert_eq!(
            split_media_line("The MEDIA: tag is explained here"),
            None.or(Some(vec![LinePart::Text(
                "The MEDIA: tag is explained here".to_owned()
            )]))
        );
        assert_eq!(split_media_line("no directive here"), None);
        assert_eq!(
            split_media_line("`MEDIA:` is a marker"),
            Some(vec![LinePart::Text("`MEDIA:` is a marker".to_owned())])
        );
        assert!(!is_image_path("/tmp/report.pdf"));
        assert!(is_image_path("/tmp/photo.JPG"));
        assert!(is_audio_path("/tmp/track.MP3"));
        assert!(is_video_path("/tmp/clip.mov"));
        assert!(!is_audio_path("/tmp/notes.txt"));
        assert_eq!(display_name("/tmp/demo clip.png"), "demo clip.png");
        assert_eq!(normalize_source("file:///tmp/a.png"), "/tmp/a.png");
    }

    #[test]
    fn attachment_policy_enforces_size_extension_and_profile_acl() {
        let mut policy = AttachmentPolicy {
            max_bytes: 10,
            allowed_extensions: Some(vec!["png".to_owned(), "pdf".to_owned()]),
            profile: Some("work".to_owned()),
        };
        assert_eq!(policy.validate("report.pdf", 10, Some("work")), Ok(()));
        assert_eq!(
            policy.validate("", 1, Some("work")),
            Err(AttachmentPolicyError::EmptyName)
        );
        assert_eq!(
            policy.validate("../secret.png", 1, Some("work")),
            Err(AttachmentPolicyError::PathTraversal)
        );
        assert!(matches!(
            policy.validate("big.png", 11, Some("work")),
            Err(AttachmentPolicyError::TooLarge { .. })
        ));
        assert_eq!(
            policy.validate("run.sh", 1, Some("work")),
            Err(AttachmentPolicyError::ExtensionNotAllowed("sh".to_owned()))
        );
        assert_eq!(
            policy.validate("report.pdf", 1, Some("personal")),
            Err(AttachmentPolicyError::WrongProfile("personal".to_owned()))
        );
        policy.allowed_extensions = None;
        assert_eq!(policy.validate("run.sh", 1, None), Ok(()));

        let policy = AttachmentPolicy::default();
        assert!(policy.validate_media_source("/tmp/plot.png").is_ok());
        assert!(
            policy
                .validate_media_source("https://host.example/image.png")
                .is_ok()
        );
        assert!(
            policy
                .validate_media_source("data:image/png;base64,AAAA")
                .is_ok()
        );
        assert!(matches!(
            policy.validate_media_source("../secret.png"),
            Err(AttachmentPolicyError::UnsafeSource(_))
        ));
        assert!(matches!(
            policy.validate_media_source("javascript:alert(1)"),
            Err(AttachmentPolicyError::UnsafeSource(_))
        ));
        assert!(matches!(
            policy.validate_media_source(""),
            Err(AttachmentPolicyError::UnsafeSource(_))
        ));
    }

    #[test]
    fn artifact_source_policy_rejects_unsafe_schemes_traversal_and_limits() {
        for safe in [
            "/tmp/chart.png",
            "https://example.test/report.pdf",
            "attachment:7",
            "data:image/png;base64,iVBORw0KGgo=",
            "file:///tmp/cat.webp",
        ] {
            assert!(validate_artifact_source(safe).is_ok(), "safe source {safe}");
        }
        assert_eq!(
            validate_artifact_source("file:///tmp/cat.webp").unwrap(),
            "/tmp/cat.webp"
        );
        assert_eq!(
            validate_artifact_source("   "),
            Err(ArtifactSourceError::Empty)
        );
        assert_eq!(
            validate_artifact_source(&"a".repeat(MAX_ARTIFACT_SOURCE_BYTES + 1)),
            Err(ArtifactSourceError::TooLong)
        );
        assert_eq!(
            validate_artifact_source(&format!(
                "data:image/png;base64,{}",
                "A".repeat(MAX_ARTIFACT_DATA_URL_BYTES)
            )),
            Err(ArtifactSourceError::DataTooLarge)
        );
        for unsafe_source in [
            "javascript:alert(1)",
            "vbscript:msgbox(1)",
            "blob:https://example/123",
            "ftp://example.test/file.png",
            "ssh://host/path",
            "data:text/html;base64,AAAA",
            "data:image/svg+xml;base64,AAAA",
            "data:application/pdf;base64,AAAA",
            "/tmp/../secret.png",
            "/tmp/line\nbreak.png",
        ] {
            let error = validate_artifact_source(unsafe_source).unwrap_err();
            let message = error.to_string();
            assert!(!message.is_empty());
            assert!(!message.contains("alert"));
            assert!(!message.contains("secret.png"));
            assert!(!message.contains("\n"));
        }
        assert!(matches!(
            validate_artifact_source("data:image/svg+xml;base64,AAAA"),
            Err(ArtifactSourceError::UnsupportedDataType)
        ));
        assert!(matches!(
            validate_artifact_source("javascript:alert(1)"),
            Err(ArtifactSourceError::UnsupportedScheme)
        ));
        assert!(matches!(
            validate_artifact_source("/tmp/../secret.png"),
            Err(ArtifactSourceError::Unsafe(_))
        ));
    }
}
