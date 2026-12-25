//! Read the connection Hermes Desktop would open on launch from its shared registry
//! (`$HERMES_HOME/gateway-connections.json`, normally `~/.hermes/gateway-connections.json`).
//!
//! The registry is shared by Hermes Desktop and the Webapp. Its shape (v2):
//! `{version, primary, launchMode: "primary" | "last-used", lastUsed, connections: [...]}`.
//! A `remote` entry carries `url` and `authMode` (`oauth` = interactive sign-in, `token` = a
//! deployment session token envelope). `local` is this machine, `cloud`/`ssh` are beyond the Rune
//! spike. Only non-secret selection fields and a readable plain token are consumed; any
//! `safeStorage` token envelope is left alone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

const LOCAL_ID: &str = "local";

/// The connection Hermes Desktop's registry says to open, reduced to what this client can dial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HermesLaunchTarget {
    Local,
    Remote {
        url: String,
        /// Only a plaintext token envelope is readable without Electron's OS-keychain crypto.
        token: Option<String>,
        label: Option<String>,
        /// Validated extra request headers (plain values only; encrypted envelopes are skipped).
        headers: BTreeMap<String, String>,
    },
    /// A selected connection kind this client cannot dial yet (cloud, SSH, ...).
    Unsupported {
        kind: String,
        label: Option<String>,
    },
}

#[derive(Debug, Deserialize, Default)]
struct Registry {
    #[serde(default)]
    primary: String,
    #[serde(default, rename = "launchMode")]
    launch_mode: String,
    #[serde(default, rename = "lastUsed")]
    last_used: String,
    #[serde(default)]
    connections: Vec<RegistryConnection>,
}

#[derive(Debug, Deserialize, Default)]
struct RegistryConnection {
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, rename = "authMode")]
    auth_mode: Option<String>,
    #[serde(default)]
    token: Option<Value>,
    #[serde(default)]
    headers: Option<Value>,
    #[serde(default, rename = "defaultProfile")]
    default_profile: Option<String>,
    #[serde(default)]
    profile: Option<String>,
}

/// Default location of the Hermes Desktop connection registry.
pub fn default_registry_path() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("HERMES_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("gateway-connections.json"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(".hermes/gateway-connections.json"))
}

/// Load the connection Hermes Desktop would launch with, if its registry is present and readable.
/// `None` means "no usable registry here" (caller falls back to local attach).
pub fn load_hermes_launch_target() -> Option<HermesLaunchTarget> {
    let path = default_registry_path()?;
    load_launch_target_from(&path)
}

/// Read a specific registry file (used by tests).
pub fn load_launch_target_from(path: &Path) -> Option<HermesLaunchTarget> {
    let raw = std::fs::read_to_string(path).ok()?;
    let registry: Registry = serde_json::from_str(&raw).ok()?;
    launch_target_from_registry(&registry)
}

fn launch_target_from_registry(registry: &Registry) -> Option<HermesLaunchTarget> {
    let selected_id = if registry.launch_mode == "last-used"
        && registry
            .connections
            .iter()
            .any(|connection| connection.id == registry.last_used)
    {
        registry.last_used.as_str()
    } else if registry
        .connections
        .iter()
        .any(|connection| connection.id == registry.primary)
    {
        registry.primary.as_str()
    } else if registry.connections.iter().any(|c| c.id == LOCAL_ID) {
        LOCAL_ID
    } else {
        return None;
    };

    let entry = registry
        .connections
        .iter()
        .find(|connection| connection.id == selected_id)?;

    match entry.kind.as_str() {
        "local" => Some(HermesLaunchTarget::Local),
        "remote" | "cloud" => {
            let url = entry.url.as_deref().map(str::trim).unwrap_or("");
            if url.is_empty() || crate::auth::http_base(url).is_err() {
                return if entry.kind == "cloud" {
                    Some(HermesLaunchTarget::Unsupported {
                        kind: entry.kind.clone(),
                        label: entry.label.clone(),
                    })
                } else {
                    None
                };
            }
            let token = if entry.auth_mode.as_deref() == Some("token") {
                plain_token(entry.token.as_ref())
            } else {
                None
            };
            Some(HermesLaunchTarget::Remote {
                url: url.to_owned(),
                token,
                label: entry.label.clone(),
                headers: plain_headers(entry.headers.as_ref()),
            })
        }
        other => Some(HermesLaunchTarget::Unsupported {
            kind: other.to_owned(),
            label: entry.label.clone(),
        }),
    }
}

/// A registry token is either a raw string or `{encoding: "plain", value: "..."}`. A
/// `safeStorage` envelope cannot be decrypted by a separate process, so it is ignored.
fn plain_token(token: Option<&Value>) -> Option<String> {
    match token? {
        Value::String(value) => non_empty(value),
        Value::Object(map) => {
            let encoding = map.get("encoding").and_then(Value::as_str);
            if encoding.is_some_and(|encoding| encoding != "plain") {
                return None;
            }
            non_empty(map.get("value").and_then(Value::as_str)?)
        }
        _ => None,
    }
}

/// Read plain header values from the registry (`{"Name": "value"}` or `{encoding:"plain", value}`).
/// Encrypted `safeStorage` entries are skipped; invalid/forbidden names are dropped by the
/// shared header validator.
fn plain_headers(headers: Option<&Value>) -> BTreeMap<String, String> {
    let Some(object) = headers.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut normalized = BTreeMap::new();
    for (name, value) in object {
        let value = match value {
            Value::String(value) => Some(value.as_str()),
            Value::Object(map) => {
                let encoding = map.get("encoding").and_then(Value::as_str);
                if encoding.is_some_and(|encoding| encoding != "plain") {
                    None
                } else {
                    map.get("value").and_then(Value::as_str)
                }
            }
            _ => None,
        };
        let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
            continue;
        };
        if let Ok(valid) =
            crate::attach::normalize_remote_headers([(name.clone(), value.to_owned())])
        {
            normalized.extend(valid);
        }
    }
    normalized
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// One safe connection import from the Hermes Desktop registry. `token` and `headers` are returned
/// separately for in-memory use by the caller; they are never part of persisted preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryImportedConnection {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub url: Option<String>,
    pub auth_mode: String,
    pub default_profile: Option<String>,
    pub token: Option<String>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryImport {
    pub connections: Vec<RegistryImportedConnection>,
    pub warnings: Vec<String>,
}

/// Read and validate every entry in a `gateway-connections.json` registry. Unsupported kinds,
/// malformed remote URLs, encrypted `safeStorage` tokens/headers and invalid header names become
/// explicit warnings instead of silently dropping data.
pub fn load_registry_connections(path: &Path) -> Result<RegistryImport, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| format!("Could not read connection registry: {error}"))?;
    let registry: Registry = serde_json::from_str(&raw)
        .map_err(|error| format!("Connection registry is not valid JSON: {error}"))?;
    let mut import = RegistryImport::default();
    for entry in &registry.connections {
        let label = entry
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or(&entry.id)
            .to_owned();
        let raw_kind = entry.kind.trim().to_ascii_lowercase();
        match raw_kind.as_str() {
            "local" => import.connections.push(RegistryImportedConnection {
                id: entry.id.trim().to_owned(),
                label,
                kind: "local".to_owned(),
                url: None,
                auth_mode: String::new(),
                default_profile: entry
                    .default_profile
                    .clone()
                    .or_else(|| entry.profile.clone())
                    .map(|profile| profile.trim().to_owned())
                    .filter(|profile| !profile.is_empty()),
                token: None,
                headers: BTreeMap::new(),
            }),
            "remote" | "cloud" => {
                let url = entry.url.as_deref().map(str::trim).unwrap_or("");
                if url.is_empty() || crate::auth::http_base(url).is_err() {
                    import.warnings.push(format!(
                        "Connection `{label}` has an invalid or missing URL and was skipped."
                    ));
                    continue;
                }
                let auth_mode = match entry.auth_mode.as_deref().map(str::trim) {
                    Some("token") => "token",
                    Some("password") | Some("login") | Some("signin") => "password",
                    Some("oauth") | Some("native-oauth") | Some("device") => "oauth",
                    Some("") | None => "password",
                    Some(other) => {
                        import.warnings.push(format!(
                            "Connection `{label}` uses unsupported auth mode `{other}`; assuming password sign-in."
                        ));
                        "password"
                    }
                }
                .to_owned();
                let mut token = None;
                let mut headers = BTreeMap::new();
                match entry.token.as_ref() {
                    Some(Value::String(value)) => {
                        let value = value.trim();
                        if !value.is_empty() {
                            token = Some(value.to_owned());
                        }
                    }
                    Some(Value::Object(map)) => {
                        let encoding = map.get("encoding").and_then(Value::as_str);
                        if encoding.is_some_and(|encoding| encoding != "plain") {
                            import.warnings.push(format!(
                                "Connection `{label}` uses an encrypted token that cannot be read here; enter a token or sign in manually."
                            ));
                        } else if let Some(value) = map
                            .get("value")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                        {
                            token = Some(value.to_owned());
                        }
                    }
                    _ => {}
                }
                if let Some(header_map) = entry.headers.as_ref().and_then(Value::as_object) {
                    for (name, value) in header_map {
                        let value = match value {
                            Value::String(value) => Some(value.clone()),
                            Value::Object(map) => {
                                let encoding = map.get("encoding").and_then(Value::as_str);
                                if encoding.is_some_and(|encoding| encoding != "plain") {
                                    import.warnings.push(format!(
                                        "Connection `{label}` has an encrypted header `{name}`; it was skipped."
                                    ));
                                    None
                                } else {
                                    map.get("value").and_then(Value::as_str).map(str::to_owned)
                                }
                            }
                            _ => None,
                        };
                        let Some(value) = value else { continue };
                        match crate::attach::normalize_remote_headers([(name.clone(), value)]) {
                            Ok(normalized) => headers.extend(normalized),
                            Err(error) => import.warnings.push(format!(
                                "Connection `{label}` header `{name}` was skipped: {error}"
                            )),
                        }
                    }
                }
                let id = entry.id.trim().to_owned();
                import.connections.push(RegistryImportedConnection {
                    id: if id.is_empty() {
                        format!("connection-{}", import.connections.len() + 1)
                    } else {
                        id
                    },
                    label,
                    kind: "remote".to_owned(),
                    url: Some(url.to_owned()),
                    auth_mode,
                    default_profile: entry
                        .default_profile
                        .clone()
                        .or_else(|| entry.profile.clone())
                        .map(|profile| profile.trim().to_owned())
                        .filter(|profile| !profile.is_empty()),
                    token,
                    headers,
                });
            }
            other => import.warnings.push(format!(
                "Connection `{label}` has unsupported kind `{other}` and was skipped."
            )),
        }
    }
    Ok(import)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn write_registry(json: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "hermes-rune-registry-{}-{}.json",
            std::process::id(),
            FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, json).expect("write registry fixture");
        path
    }

    #[test]
    fn selected_primary_remote_becomes_a_remote_target() {
        let path = write_registry(
            r#"{
              "version": 2,
              "primary": "lab",
              "launchMode": "primary",
              "lastUsed": "local",
              "connections": [
                {"id": "local", "kind": "local", "label": "This device"},
                {"id": "lab", "kind": "remote", "label": "lab.example:9120", "url": "https://lab.example/hermes/", "authMode": "oauth"}
              ]
            }"#,
        );
        let target = load_launch_target_from(&path).expect("target");
        assert_eq!(
            target,
            HermesLaunchTarget::Remote {
                url: "https://lab.example/hermes/".to_owned(),
                token: None,
                label: Some("lab.example:9120".to_owned()),
                headers: BTreeMap::new(),
            }
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn last_used_launch_mode_overrides_primary() {
        let path = write_registry(
            r#"{
              "primary": "local",
              "launchMode": "last-used",
              "lastUsed": "remote-a",
              "connections": [
                {"id": "local", "kind": "local"},
                {"id": "remote-a", "kind": "remote", "url": "http://192.168.1.146:9119", "authMode": "oauth"}
              ]
            }"#,
        );
        let target = load_launch_target_from(&path).expect("target");
        assert!(matches!(
            target,
            HermesLaunchTarget::Remote { ref url, token: None, .. } if url == "http://192.168.1.146:9119"
        ));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_launch_mode_ids_fall_back_to_primary_then_local() {
        let registry: Registry = serde_json::from_str(
            r#"{"primary":"missing","launchMode":"last-used","lastUsed":"gone","connections":[{"id":"local","kind":"local"}]}"#,
        )
        .unwrap();
        assert_eq!(
            launch_target_from_registry(&registry),
            Some(HermesLaunchTarget::Local)
        );
    }

    #[test]
    fn token_mode_reads_only_a_plain_envelope_not_safe_storage() {
        let registry: Registry = serde_json::from_str(
            r#"{
              "primary": "t1",
              "connections": [{"id": "t1", "kind": "remote", "url": "https://one.example", "authMode": "token", "token": {"encoding": "plain", "value": "plain-token"}}]
            }"#,
        )
        .unwrap();
        assert!(matches!(
            launch_target_from_registry(&registry),
            Some(HermesLaunchTarget::Remote { token: Some(ref token), .. }) if token == "plain-token"
        ));

        let encrypted: Registry = serde_json::from_str(
            r#"{
              "primary": "t2",
              "connections": [{"id": "t2", "kind": "remote", "url": "https://two.example", "authMode": "token", "token": {"encoding": "safeStorage", "value": "ciphertext"}}]
            }"#,
        )
        .unwrap();
        assert!(matches!(
            launch_target_from_registry(&encrypted),
            Some(HermesLaunchTarget::Remote { token: None, .. })
        ));
    }

    #[test]
    fn cloud_connection_with_url_and_plain_headers_resolves_as_remote() {
        let registry: Registry = serde_json::from_str(
            r#"{
              "primary": "cloud-1",
              "connections": [{
                "id": "cloud-1", "kind": "cloud", "label": "Work Cloud",
                "url": "https://cloud.example/hermes", "authMode": "oauth",
                "headers": {
                  "CF-Access-Client-Id": "cf-id",
                  "CF-Access-Client-Secret": {"encoding": "plain", "value": "cf-secret"},
                  "Encrypted": {"encoding": "safeStorage", "value": "ciphertext"},
                  "Bad Name": "ignored"
                }
              }]
            }"#,
        )
        .unwrap();
        let target = launch_target_from_registry(&registry).expect("cloud target");
        match target {
            HermesLaunchTarget::Remote { url, headers, .. } => {
                assert_eq!(url, "https://cloud.example/hermes");
                assert_eq!(
                    headers.get("CF-Access-Client-Id").map(String::as_str),
                    Some("cf-id")
                );
                assert_eq!(
                    headers.get("CF-Access-Client-Secret").map(String::as_str),
                    Some("cf-secret")
                );
                assert_eq!(
                    headers.len(),
                    2,
                    "encrypted and invalid headers are skipped"
                );
            }
            other => panic!("expected remote cloud target, got {other:?}"),
        }
    }

    #[test]
    fn unsupported_selected_kind_is_reported_not_treated_as_local() {
        let registry: Registry = serde_json::from_str(
            r#"{
              "primary": "cloud-1",
              "connections": [{"id": "local", "kind": "local"}, {"id": "cloud-1", "kind": "cloud", "label": "Work Cloud"}]
            }"#,
        )
        .unwrap();
        assert_eq!(
            launch_target_from_registry(&registry),
            Some(HermesLaunchTarget::Unsupported {
                kind: "cloud".to_owned(),
                label: Some("Work Cloud".to_owned()),
            })
        );
    }

    #[test]
    fn malformed_or_missing_registry_yields_none() {
        let path = write_registry("{not json");
        assert!(load_launch_target_from(&path).is_none());
        let _ = std::fs::remove_file(path);
        assert!(
            load_launch_target_from(Path::new("/nonexistent/hermes-rune/registry.json")).is_none()
        );
    }
    #[test]
    fn registry_import_reports_unsupported_kinds_encrypted_tokens_and_invalid_urls() {
        let path = write_registry(
            r#"{
              "version": 2,
              "primary": "lab",
              "connections": [
                {"id": "local", "kind": "local", "label": "This device"},
                {"id": "lab", "kind": "remote", "label": "Lab", "url": "https://lab.example/hermes/", "authMode": "token", "token": {"encoding": "plain", "value": "plain-token"}, "headers": {"X-Proxy": {"encoding": "plain", "value": "ok"}}, "defaultProfile": "research"},
                {"id": "vault", "kind": "remote", "label": "Vault", "url": "https://vault.example", "authMode": "token", "token": {"encoding": "safeStorage", "value": "opaque"}},
                {"id": "ssh", "kind": "ssh", "label": "Bastion"},
                {"id": "bad", "kind": "remote", "label": "Bad URL", "url": "not a url"}
              ]
            }"#,
        );
        let import = load_registry_connections(&path).expect("registry import");
        assert_eq!(import.connections.len(), 3);
        assert_eq!(import.connections[0].kind, "local");
        assert_eq!(import.connections[1].id, "lab");
        assert_eq!(
            import.connections[1].url.as_deref(),
            Some("https://lab.example/hermes/")
        );
        assert_eq!(import.connections[1].auth_mode, "token");
        assert_eq!(
            import.connections[1].default_profile.as_deref(),
            Some("research")
        );
        assert_eq!(import.connections[1].token.as_deref(), Some("plain-token"));
        assert_eq!(
            import.connections[1]
                .headers
                .get("X-Proxy")
                .map(String::as_str),
            Some("ok")
        );
        assert_eq!(import.connections[2].id, "vault");
        assert!(import.connections[2].token.is_none());
        assert!(
            import
                .warnings
                .iter()
                .any(|warning| warning.contains("encrypted token"))
        );
        assert!(
            import
                .warnings
                .iter()
                .any(|warning| warning.contains("unsupported kind `ssh`"))
        );
        assert!(
            import
                .warnings
                .iter()
                .any(|warning| warning.contains("invalid or missing URL"))
        );
        let _ = std::fs::remove_file(path);

        assert!(load_registry_connections(Path::new("/definitely/missing/registry.json")).is_err());
        let bad = write_registry("not json");
        assert!(
            load_registry_connections(&bad)
                .unwrap_err()
                .contains("not valid JSON")
        );
        let _ = std::fs::remove_file(bad);
    }
}
