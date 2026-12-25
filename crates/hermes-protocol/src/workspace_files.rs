//! Safe workspace file listing and read-only text preview helpers.
//!
//! Paths are validated lexically (no absolute paths, `..`, NUL or prefix components) and local
//! helpers canonicalize both the project root and the target so symlinks cannot escape the root.
//! Remote responses are parsed defensively and capped to a bounded number of entries/text bytes.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::attach::{Endpoint, LocalGatewayAccess};
use crate::auth::{encode_path_segment, profile_rest_request};
use crate::error::ProtocolError;

/// Maximum directory entries returned for one listing.
pub const MAX_WORKSPACE_ENTRIES: usize = 500;
/// Maximum text bytes read into a file preview.
pub const MAX_WORKSPACE_PREVIEW_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WorkspaceEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, rename = "isDirectory", alias = "is_directory")]
    pub is_directory: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WorkspaceListing {
    #[serde(default)]
    pub entries: Vec<WorkspaceEntry>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(skip)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WorkspaceFilePreview {
    #[serde(default)]
    pub binary: bool,
    #[serde(default, rename = "byteSize", alias = "byte_size")]
    pub byte_size: u64,
    #[serde(default)]
    pub language: String,
    #[serde(default, rename = "mimeType", alias = "mime_type")]
    pub mime_type: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

/// Validate a path relative to the workspace root. Returns the normalized relative path.
pub fn validate_workspace_relative_path(raw: &str) -> Result<PathBuf, ProtocolError> {
    if raw.contains('\0') {
        return Err(ProtocolError::Config(
            "Path contains an invalid NUL character.".to_owned(),
        ));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(ProtocolError::Config(
            "Path must be relative to the project root.".to_owned(),
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ProtocolError::Config(
                    "Path escapes the project root.".to_owned(),
                ));
            }
        }
    }
    Ok(normalized)
}

/// Join a validated relative path onto a project root for display/API use.
pub fn join_workspace_full_path(root: &str, relative: &str) -> Result<String, ProtocolError> {
    let root = root.trim();
    if root.is_empty() {
        return Err(ProtocolError::Config(
            "Workspace root is not configured.".to_owned(),
        ));
    }
    let relative = validate_workspace_relative_path(relative)?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    if relative.is_empty() {
        return Ok(root.trim_end_matches('/').to_owned());
    }
    Ok(format!(
        "{}/{}",
        root.trim_end_matches('/'),
        relative.trim_start_matches('/')
    ))
}

/// Resolve a local path under `root`, rejecting symlinks and other canonical escapes.
pub fn resolve_local_workspace_path(root: &Path, relative: &str) -> Result<PathBuf, ProtocolError> {
    let relative = validate_workspace_relative_path(relative)?;
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        ProtocolError::Config(format!("Could not open the project root: {error}"))
    })?;
    let candidate = if relative.as_os_str().is_empty() {
        canonical_root.clone()
    } else {
        canonical_root.join(relative)
    };
    let resolved = fs::canonicalize(&candidate).map_err(|error| {
        ProtocolError::Config(format!("Could not open the requested path: {error}"))
    })?;
    if !resolved.starts_with(&canonical_root) {
        return Err(ProtocolError::Config(
            "Path escapes the project root.".to_owned(),
        ));
    }
    Ok(resolved)
}

/// Read one local directory listing, skipping hidden/escaping symlink entries and capping entries.
pub fn list_local_workspace_dir(
    root: &Path,
    relative: &str,
) -> Result<WorkspaceListing, ProtocolError> {
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        ProtocolError::Config(format!("Could not open the project root: {error}"))
    })?;
    let target = resolve_local_workspace_path(&canonical_root, relative)?;
    let metadata = fs::metadata(&target)
        .map_err(|error| ProtocolError::Config(format!("Could not inspect folder: {error}")))?;
    if !metadata.is_dir() {
        return Err(ProtocolError::Config(
            "Requested path is not a folder.".to_owned(),
        ));
    }
    let scan = fs::read_dir(&target)
        .map_err(|error| ProtocolError::Config(format!("Could not read folder: {error}")))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for item in scan {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('\0')
            || matches!(
                name.as_str(),
                ".git" | ".hg" | ".svn" | "node_modules" | "target"
            )
        {
            continue;
        }
        let path = item.path();
        let resolved = match fs::canonicalize(&path) {
            Ok(resolved) => resolved,
            Err(_) => continue,
        };
        if !resolved.starts_with(&canonical_root) {
            // Never expose a symlink that escapes the project root.
            continue;
        }
        let is_directory = resolved.is_dir();
        if entries.len() >= MAX_WORKSPACE_ENTRIES {
            truncated = true;
            break;
        }
        entries.push(WorkspaceEntry {
            name,
            path: resolved.to_string_lossy().into_owned(),
            is_directory,
        });
    }
    sort_workspace_entries(&mut entries);
    Ok(WorkspaceListing {
        entries,
        error: None,
        truncated,
    })
}

/// Read a local read-only text preview (binary detection, byte cap, extension language).
pub fn read_local_workspace_preview(
    root: &Path,
    relative: &str,
) -> Result<WorkspaceFilePreview, ProtocolError> {
    let target = resolve_local_workspace_path(root, relative)?;
    let metadata = fs::metadata(&target)
        .map_err(|error| ProtocolError::Config(format!("Could not inspect file: {error}")))?;
    if !metadata.is_file() {
        return Err(ProtocolError::Config(
            "Requested path is not a file.".to_owned(),
        ));
    }
    let byte_size = metadata.len();
    let read_limit = MAX_WORKSPACE_PREVIEW_BYTES as u64;
    let file = fs::File::open(&target)
        .map_err(|error| ProtocolError::Config(format!("Could not read file: {error}")))?;
    let mut bytes = Vec::new();
    file.take(read_limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| ProtocolError::Config(format!("Could not read file: {error}")))?;
    let truncated = byte_size > read_limit || bytes.len() as u64 > read_limit;
    if bytes.len() > MAX_WORKSPACE_PREVIEW_BYTES {
        bytes.truncate(MAX_WORKSPACE_PREVIEW_BYTES);
    }
    let probe_len = bytes.len().min(4096);
    let binary = bytes[..probe_len].contains(&0);
    let language = workspace_language_for_path(&target.to_string_lossy());
    Ok(WorkspaceFilePreview {
        binary,
        byte_size,
        language: language.to_owned(),
        mime_type: workspace_mime_for_path(&target.to_string_lossy()).to_owned(),
        path: target.to_string_lossy().into_owned(),
        text: if binary {
            String::new()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        },
        truncated,
    })
}

/// Parse a gateway `/api/fs/list` answer defensively (cap entries, filter unsafe names).
pub fn parse_workspace_listing(value: Value) -> Result<WorkspaceListing, ProtocolError> {
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Ok(WorkspaceListing {
            entries: Vec::new(),
            error: Some(error.to_owned()),
            truncated: false,
        });
    }
    let entries = value
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut parsed = Vec::new();
    let mut truncated = false;
    for item in entries {
        let Ok(entry) = serde_json::from_value::<WorkspaceEntry>(item) else {
            continue;
        };
        if entry.name.is_empty()
            || entry.name == "."
            || entry.name == ".."
            || entry.name.contains('\0')
            || entry.name.contains('/')
            || entry.name.contains('\\')
        {
            continue;
        }
        if parsed.len() >= MAX_WORKSPACE_ENTRIES {
            truncated = true;
            break;
        }
        parsed.push(entry);
    }
    sort_workspace_entries(&mut parsed);
    Ok(WorkspaceListing {
        entries: parsed,
        error: None,
        truncated,
    })
}

/// Parse a gateway `/api/fs/read-text` answer defensively.
pub fn parse_workspace_file_preview(value: Value) -> Result<WorkspaceFilePreview, ProtocolError> {
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let message = value
            .get("message")
            .or_else(|| value.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("File read failed");
        return Err(ProtocolError::Config(message.to_owned()));
    }
    let mut preview: WorkspaceFilePreview = serde_json::from_value(value).map_err(|error| {
        ProtocolError::InvalidFrame(format!("Invalid file preview response: {error}"))
    })?;
    if preview.language.trim().is_empty() {
        preview.language = workspace_language_for_path(&preview.path).to_owned();
    }
    if preview.text.len() > MAX_WORKSPACE_PREVIEW_BYTES {
        let mut end = MAX_WORKSPACE_PREVIEW_BYTES;
        while end > 0 && !preview.text.is_char_boundary(end) {
            end -= 1;
        }
        preview.text.truncate(end);
        preview.truncated = true;
    }
    Ok(preview)
}

/// Fetch a profile-scoped `/api/fs/list` answer through the active endpoint (remote REST or loopback
/// local gateway). Paths are validated before the request and the response is capped defensively.
pub fn fetch_workspace_listing(
    endpoint: &Endpoint,
    local_http: Option<&LocalGatewayAccess>,
    profile_home: Option<&str>,
    root: &str,
    relative: &str,
    profile: &str,
) -> Result<WorkspaceListing, ProtocolError> {
    let full = join_workspace_full_path(root, relative)?;
    let mut path = format!("/api/fs/list?path={}", encode_path_segment(&full));
    append_profile_query(&mut path, profile);
    let value = profile_rest_request(endpoint, local_http, profile_home, "GET", &path, None)?;
    parse_workspace_listing(value)
}

/// Fetch a profile-scoped `/api/fs/read-text` preview through the active endpoint.
pub fn fetch_workspace_file_preview(
    endpoint: &Endpoint,
    local_http: Option<&LocalGatewayAccess>,
    profile_home: Option<&str>,
    root: &str,
    relative: &str,
    profile: &str,
    session_id: Option<&str>,
) -> Result<WorkspaceFilePreview, ProtocolError> {
    let full = join_workspace_full_path(root, relative)?;
    let mut path = format!("/api/fs/read-text?path={}", encode_path_segment(&full));
    append_profile_query(&mut path, profile);
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        path.push_str("&session_id=");
        path.push_str(&encode_path_segment(session_id));
    }
    let value = profile_rest_request(endpoint, local_http, profile_home, "GET", &path, None)?;
    parse_workspace_file_preview(value)
}

fn append_profile_query(path: &mut String, profile: &str) {
    let profile = profile.trim();
    if !profile.is_empty() && !profile.eq_ignore_ascii_case("default") {
        path.push_str("&profile=");
        path.push_str(&encode_path_segment(profile));
    }
}

/// Basic extension-to-language mapping shared by local and remote previews.
pub fn workspace_language_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "c" | "h" => "c",
        "conf" => "ini",
        "cpp" | "hpp" | "cc" | "cxx" => "cpp",
        "css" => "css",
        "csv" => "csv",
        "go" => "go",
        "graphql" => "graphql",
        "html" | "htm" => "html",
        "java" => "java",
        "js" | "mjs" => "javascript",
        "json" => "json",
        "jsx" => "jsx",
        "kt" => "kotlin",
        "lua" => "lua",
        "md" | "markdown" => "markdown",
        "py" => "python",
        "rb" => "ruby",
        "rs" => "rust",
        "sh" | "zsh" => "shell",
        "sql" => "sql",
        "svg" | "xml" => "xml",
        "toml" => "toml",
        "ts" => "typescript",
        "tsx" => "tsx",
        "yaml" | "yml" => "yaml",
        _ => "text",
    }
}

fn workspace_mime_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "md" | "markdown" | "txt" | "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "c"
        | "h" | "cpp" | "hpp" | "css" | "toml" | "yaml" | "yml" | "sh" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn sort_workspace_entries(entries: &mut [WorkspaceEntry]) {
    entries.sort_by(|left, right| {
        right
            .is_directory
            .cmp(&left.is_directory)
            .then_with(|| {
                left.name
                    .to_ascii_lowercase()
                    .cmp(&right.name.to_ascii_lowercase())
            })
            .then_with(|| left.name.cmp(&right.name))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hermes-rune-fs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn relative_path_validation_rejects_traversal_and_absolute_paths() {
        assert_eq!(
            validate_workspace_relative_path("src/./main.rs").unwrap(),
            PathBuf::from("src/main.rs")
        );
        assert_eq!(
            validate_workspace_relative_path("").unwrap(),
            PathBuf::new()
        );
        for raw in [
            "../secret",
            "src/../../secret",
            "/etc/passwd",
            "src/\0evil",
            "..",
        ] {
            let error = validate_workspace_relative_path(raw).expect_err("unsafe path");
            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains("secret"), "{rendered}");
        }
        assert_eq!(
            join_workspace_full_path("/home/user/project/", "src/main.rs").unwrap(),
            "/home/user/project/src/main.rs"
        );
        assert!(join_workspace_full_path("", "a").is_err());
    }

    #[test]
    fn local_listing_and_preview_handle_limits_binary_and_symlink_escape() {
        let root = temp_root("local");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src").join("main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .unwrap();
        fs::write(root.join("README.md"), "# Demo\n").unwrap();
        fs::write(root.join("data.bin"), [0u8, 159, 146, 150]).unwrap();
        let outside = temp_root("outside");
        fs::write(outside.join("secret.txt"), "outside secret").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("escape.txt"))
                .unwrap();
        }
        let listing = list_local_workspace_dir(&root, "").unwrap();
        let names: Vec<&str> = listing
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert!(names.contains(&"src"));
        assert!(names.contains(&"README.md"));
        assert!(
            !names.contains(&"escape.txt"),
            "escaping symlink must be hidden"
        );
        assert!(listing.entries[0].is_directory, "folders sort first");
        #[cfg(unix)]
        {
            let error = resolve_local_workspace_path(&root, "escape.txt")
                .expect_err("escaping symlink must be rejected");
            assert!(
                error.to_string().contains("escapes the project root"),
                "{error}"
            );
        }
        let preview = read_local_workspace_preview(&root, "src/main.rs").unwrap();
        assert_eq!(preview.language, "rust");
        assert!(!preview.binary);
        assert!(preview.text.contains("println!"));
        let binary = read_local_workspace_preview(&root, "data.bin").unwrap();
        assert!(binary.binary);
        assert!(binary.text.is_empty());

        // Large file is truncated to the preview cap with a flag.
        let large = vec![b'a'; MAX_WORKSPACE_PREVIEW_BYTES + 100];
        fs::write(root.join("large.txt"), large).unwrap();
        let preview = read_local_workspace_preview(&root, "large.txt").unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.text.len(), MAX_WORKSPACE_PREVIEW_BYTES);
        assert!(preview.byte_size > MAX_WORKSPACE_PREVIEW_BYTES as u64);

        // Entry count cap.
        for index in 0..(MAX_WORKSPACE_ENTRIES + 5) {
            fs::write(root.join(format!("many-{index:04}.txt")), "x").unwrap();
        }
        let listing = list_local_workspace_dir(&root, "").unwrap();
        assert_eq!(listing.entries.len(), MAX_WORKSPACE_ENTRIES);
        assert!(listing.truncated);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn remote_preview_truncation_respects_utf8_boundaries() {
        let text = "ą".repeat(MAX_WORKSPACE_PREVIEW_BYTES / 2 + 16);
        let preview = parse_workspace_file_preview(serde_json::json!({
            "binary": false,
            "byteSize": text.len(),
            "language": "text",
            "mimeType": "text/plain",
            "path": "/p/notes.txt",
            "text": text,
            "truncated": true
        }))
        .unwrap();
        assert!(preview.text.len() <= MAX_WORKSPACE_PREVIEW_BYTES);
        assert!(preview.truncated);
        assert!(preview.text.chars().all(|ch| ch == 'ą'));

        // Even a server claiming `truncated: false` cannot exceed the preview byte cap.
        let oversized = "x".repeat(MAX_WORKSPACE_PREVIEW_BYTES + 64);
        let preview = parse_workspace_file_preview(serde_json::json!({
            "binary": false,
            "byteSize": oversized.len(),
            "language": "text",
            "mimeType": "text/plain",
            "path": "/p/big.txt",
            "text": oversized,
            "truncated": false
        }))
        .unwrap();
        assert_eq!(preview.text.len(), MAX_WORKSPACE_PREVIEW_BYTES);
        assert!(preview.truncated);
    }

    #[test]
    fn remote_responses_are_parsed_defensively_and_redacted_from_errors() {
        let listing = parse_workspace_listing(serde_json::json!({
            "entries": [
                {"name": "src", "path": "/p/src", "isDirectory": true},
                {"name": "../escape", "path": "/secret", "isDirectory": false},
                {"name": "README.md", "path": "/p/README.md", "isDirectory": false}
            ]
        }))
        .unwrap();
        let names: Vec<&str> = listing
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["src", "README.md"]);
        let missing =
            parse_workspace_listing(serde_json::json!({"entries": [], "error": "ENOENT"})).unwrap();
        assert_eq!(missing.error.as_deref(), Some("ENOENT"));
        let preview = parse_workspace_file_preview(serde_json::json!({
            "binary": false,
            "byteSize": 12,
            "language": "rust",
            "mimeType": "text/plain",
            "path": "/p/src/main.rs",
            "text": "fn main() {}",
            "truncated": false
        }))
        .unwrap();
        assert_eq!(preview.byte_size, 12);
        assert_eq!(preview.language, "rust");
        assert_eq!(preview.text, "fn main() {}");
        let failure = parse_workspace_file_preview(serde_json::json!({
            "ok": false,
            "error": "not_found",
            "message": "File is missing"
        }))
        .unwrap_err();
        assert!(failure.to_string().contains("File is missing"));
        assert_eq!(workspace_language_for_path("a.rs"), "rust");
        assert_eq!(workspace_language_for_path("Makefile"), "text");
    }
}
