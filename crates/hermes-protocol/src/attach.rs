//! Resolve how to dial a Hermes gateway: either attach to the local host gateway through
//! `hermes gateway attach --json`, or dial an explicitly configured remote gateway.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use url::Url;

use crate::auth::RemoteSession;
use crate::error::ProtocolError;
use crate::model::AttachInfo;

/// Endpoint configuration chosen by the user or environment, before a single-use local ticket is
/// minted.
#[derive(Clone)]
pub enum Endpoint {
    /// Run `[hermes_bin] gateway attach --json` (default binary: `$HERMES_BIN`, then `hermes`).
    LocalAttach { hermes_bin: Option<PathBuf> },
    /// Dial an explicit HTTP(S) or WS(S) gateway URL. A token is added as `?token=` over WS(S);
    /// validated custom headers (Cloudflare Access, deployment proxy) ride HTTP and WS requests.
    Remote {
        url: String,
        token: Option<String>,
        headers: BTreeMap<String, String>,
    },
    /// A password-authenticated remote gateway. Holds only the cookie-issuing HTTP session, not
    /// the password; each connect mints a fresh one-use WebSocket ticket.
    RemoteSignIn { session: Arc<RemoteSession> },
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocalAttach { hermes_bin } => f
                .debug_struct("LocalAttach")
                .field("hermes_bin", hermes_bin)
                .finish(),
            Self::Remote {
                url,
                token,
                headers,
            } => f
                .debug_struct("Remote")
                .field("url", &redact_url(url))
                .field("token", &token.as_ref().map(|_| "<redacted>"))
                .field("headers", &format_args!("<{} headers>", headers.len()))
                .finish(),
            Self::RemoteSignIn { session } => f
                .debug_struct("RemoteSignIn")
                .field("session", session)
                .finish(),
        }
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self::LocalAttach { hermes_bin: None }
    }
}

/// A concrete dial target. `url` can contain a one-use ticket or token, so its `Debug` output is
/// always redacted and the value is never written to the UI.
#[derive(Clone, Default)]
pub struct GatewayTarget {
    pub url: String,
    pub protocols: Vec<String>,
    pub display_host: String,
    pub origin: Option<String>,
    pub protocol: Option<String>,
    /// Same-user local gateway metadata used to mint one-request native HTTP grants. Never holds
    /// a ticket or token itself.
    pub local_http: Option<LocalGatewayAccess>,
    /// Validated extra request headers (Cloudflare Access, deployment proxies). Values may be
    /// secrets; `Debug` must only ever report the count.
    pub headers: BTreeMap<String, String>,
}

const FORBIDDEN_REMOTE_HEADER_NAMES: &[&str] = &[
    "host",
    "content-length",
    "connection",
    "upgrade",
    "transfer-encoding",
    "te",
    "trailer",
    "proxy-authorization",
    "proxy-connection",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-protocol",
    "sec-websocket-extensions",
];

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn sanitize_header_value(name: &str, value: &str) -> Result<String, ProtocolError> {
    if let Some((index, _)) = value
        .bytes()
        .enumerate()
        .find(|(_, byte)| *byte == b'\r' || *byte == b'\n' || *byte < 0x20 || *byte == 0x7f)
    {
        return Err(ProtocolError::Config(format!(
            "request header `{name}` value contains control characters at byte {index}"
        )));
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ProtocolError::Config(
            "request header value is empty".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate and normalize extra connection headers. Rejects CR/LF/control characters, empty
/// values, malformed names and hop-by-hop/WebSocket handshake headers the transport owns.
pub fn normalize_remote_headers(
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<BTreeMap<String, String>, ProtocolError> {
    let mut normalized = BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    for (raw_name, raw_value) in headers {
        let name = raw_name.trim().to_owned();
        if !valid_header_name(&name) {
            return Err(ProtocolError::Config(format!(
                "request header has an invalid name: {:?}",
                name
            )));
        }
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_REMOTE_HEADER_NAMES.contains(&lower.as_str()) {
            return Err(ProtocolError::Config(format!(
                "request header `{name}` is managed by the transport and cannot be overridden"
            )));
        }
        if !seen.insert(lower) {
            return Err(ProtocolError::Config(format!(
                "duplicate request header `{name}`"
            )));
        }
        normalized.insert(name.clone(), sanitize_header_value(&name, &raw_value)?);
    }
    Ok(normalized)
}

/// Non-secret identity of a locally attached gateway endpoint. Used to mint a single-use
/// `native-http` ticket on the gateway's private control socket for REST calls such as the
/// authoritative session list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGatewayAccess {
    pub api_origin: String,
    pub profile_id: String,
    pub instance_id: String,
    pub control_home: Option<String>,
}

impl std::fmt::Debug for GatewayTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayTarget")
            .field("url", &redact_url(&self.url))
            .field(
                "protocols",
                &format_args!("<{} values>", self.protocols.len()),
            )
            .field("display_host", &self.display_host)
            .field("protocol", &self.protocol)
            .field("headers", &format_args!("<{} headers>", self.headers.len()))
            .finish()
    }
}

/// Remove the query string, fragment and user info from a URL for logs and UI. Tokens and attach
/// tickets live in the query or the protocols header, and passwords in user info; none is shown.
pub fn redact_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut parsed) => {
            parsed.set_query(None);
            parsed.set_fragment(None);
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.to_string()
        }
        Err(_) => "<invalid url>".to_owned(),
    }
}

fn find_hermes(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    if let Ok(path) = std::env::var("HERMES_BIN") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local/bin/hermes");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    Some(PathBuf::from("hermes"))
}

/// Mint a fresh one-use attach ticket from the local Hermes CLI. This attaches to an existing
/// host gateway; it does not install, start or replace the Hermes runtime.
pub fn attach_local(hermes_bin: Option<&Path>) -> Result<AttachInfo, ProtocolError> {
    let binary = find_hermes(hermes_bin).unwrap_or_else(|| PathBuf::from("hermes"));
    let command_label = binary.display().to_string();
    let output = Command::new(&binary)
        .args(["gateway", "attach", "--json"])
        .output()
        .map_err(|error| ProtocolError::AttachSpawn {
            command: command_label.clone(),
            message: error.to_string(),
        })?;

    if !output.status.success() {
        // stderr may contain environment details; keep only a short first line.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr.lines().next().unwrap_or("").trim();
        let message = if line.is_empty() {
            format!("exited with {}", output.status)
        } else {
            format!("exited with {}: {}", output.status, truncate(line, 240))
        };
        return Err(ProtocolError::AttachFailed {
            command: command_label,
            message,
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let info: AttachInfo =
        serde_json::from_str(stdout.trim()).map_err(|error| ProtocolError::AttachFailed {
            command: command_label.clone(),
            message: format!("invalid attach JSON ({error})"),
        })?;
    validate_attach(info)
}

fn validate_attach(info: AttachInfo) -> Result<AttachInfo, ProtocolError> {
    if info.state != "ready" {
        let detail = info
            .detail
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| {
                info.reason_code
                    .clone()
                    .unwrap_or_else(|| "no detail from attach".to_owned())
            });
        return Err(ProtocolError::AttachNotReady {
            state: if info.state.is_empty() {
                "unknown".to_owned()
            } else {
                info.state.clone()
            },
            detail: truncate(&detail, 300),
        });
    }
    let parsed = Url::parse(&info.url).map_err(|error| {
        ProtocolError::Config(format!("attach returned an invalid gateway URL ({error})"))
    })?;
    if !matches!(parsed.scheme(), "ws" | "wss") {
        return Err(ProtocolError::Config(format!(
            "attach returned unsupported scheme `{}`",
            parsed.scheme()
        )));
    }
    if info.protocols.is_empty() || info.protocols.iter().any(|p| !valid_header_value(p)) {
        return Err(ProtocolError::Config(
            "attach returned no usable WebSocket subprotocols".to_owned(),
        ));
    }
    Ok(info)
}

fn valid_header_value(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic() && b != b',')
}

/// Turn an explicit HTTP(S)/WS(S) URL, optional token and validated custom headers into a
/// concrete dial target.
pub fn resolve_remote_with_headers(
    url: &str,
    token: Option<&str>,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<GatewayTarget, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    let raw = url.trim();
    if raw.is_empty() {
        return Err(ProtocolError::Config("gateway URL is empty".to_owned()));
    }
    let mut parsed = Url::parse(raw)
        .map_err(|error| ProtocolError::Config(format!("gateway URL is not valid: {error}")))?;
    let ws_scheme = match parsed.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        other => {
            return Err(ProtocolError::Config(format!(
                "gateway URL must be http(s) or ws(s), got `{other}`"
            )));
        }
    };
    let host = parsed
        .host_str()
        .ok_or_else(|| ProtocolError::Config("gateway URL has no host".to_owned()))?
        .to_owned();
    parsed.set_scheme(ws_scheme).map_err(|_| {
        ProtocolError::Config("could not convert gateway URL to a WebSocket URL".to_owned())
    })?;
    parsed.set_fragment(None);
    // A bare origin or a path that does not already end at /api/ws is treated as the gateway base
    // (including reverse-proxy prefixes such as /hermes). Keep an explicit endpoint path intact.
    let path = parsed.path().trim_end_matches('/').to_owned();
    if !path.ends_with("/api/ws") {
        parsed.set_path(&format!("{path}/api/ws"));
    }
    // Replace any stale token query while preserving unrelated reverse-proxy parameters.
    let existing: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(key, _)| key != "token")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let mut query = parsed.query_pairs_mut();
    query.clear();
    for (key, value) in existing {
        query.append_pair(&key, &value);
    }
    if let Some(token) = token.map(str::trim).filter(|value| !value.is_empty()) {
        query.append_pair("token", token);
    }
    drop(query);
    let origin = {
        let mut base = parsed.clone();
        base.set_query(None);
        base.set_path("");
        base.to_string().trim_end_matches('/').to_owned()
    };
    let display_host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    Ok(GatewayTarget {
        url: parsed.to_string(),
        protocols: Vec::new(),
        display_host,
        origin: Some(origin),
        protocol: None,
        local_http: None,
        headers,
    })
}

/// Turn an explicit HTTP(S)/WS(S) URL and optional token into a concrete dial target.
pub fn resolve_remote(url: &str, token: Option<&str>) -> Result<GatewayTarget, ProtocolError> {
    resolve_remote_with_headers(url, token, std::iter::empty())
}

/// Resolve the configured endpoint into a concrete target, minting a fresh local ticket when
/// needed.
pub fn resolve_target(endpoint: &Endpoint) -> Result<GatewayTarget, ProtocolError> {
    match endpoint {
        Endpoint::LocalAttach { hermes_bin } => {
            let info = attach_local(hermes_bin.as_deref())?;
            let parsed = Url::parse(&info.url)
                .map_err(|error| ProtocolError::Config(format!("invalid gateway URL: {error}")))?;
            let host = parsed.host_str().unwrap_or("local gateway");
            let display_host = match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
            let local_http = info.endpoint.as_ref().and_then(|endpoint| {
                let api_origin = endpoint
                    .api_origin
                    .clone()
                    .filter(|origin| !origin.trim().is_empty())?;
                let profile_id = endpoint
                    .profile_id
                    .clone()
                    .filter(|profile| !profile.trim().is_empty())?;
                let instance_id = endpoint
                    .instance_id
                    .clone()
                    .filter(|instance| !instance.trim().is_empty())?;
                Some(LocalGatewayAccess {
                    api_origin,
                    profile_id,
                    instance_id,
                    control_home: endpoint
                        .control_home
                        .clone()
                        .filter(|home| !home.trim().is_empty()),
                })
            });
            let origin = info
                .endpoint
                .as_ref()
                .and_then(|endpoint| endpoint.api_origin.clone());
            Ok(GatewayTarget {
                url: info.url,
                protocols: info.protocols,
                display_host,
                origin,
                protocol: info.protocol,
                local_http,
                headers: BTreeMap::new(),
            })
        }
        Endpoint::Remote {
            url,
            token,
            headers,
        } => resolve_remote_with_headers(
            url,
            token.as_deref(),
            headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        ),
        Endpoint::RemoteSignIn { session } => session.gateway_target(),
    }
}

fn truncate(value: &str, max_chars: usize) -> String {
    let mut out: String = value.chars().take(max_chars).collect();
    if value.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_http_url_becomes_websocket_with_token_and_proxy_prefix() {
        let target = resolve_remote("https://hermes.example/hermes/", Some("s3cret")).unwrap();
        assert_eq!(
            target.url,
            "wss://hermes.example/hermes/api/ws?token=s3cret"
        );
        assert_eq!(target.display_host, "hermes.example");
        assert_eq!(target.origin.as_deref(), Some("wss://hermes.example"));
        assert!(format!("{target:?}").contains("wss://hermes.example/hermes/api/ws"));
        assert!(!format!("{target:?}").contains("s3cret"));
    }

    #[test]
    fn explicit_ws_url_is_kept_and_auth_query_is_replaced() {
        let target =
            resolve_remote("ws://127.0.0.1:9000/api/ws?token=old&x=1", Some("new")).unwrap();
        assert_eq!(target.url, "ws://127.0.0.1:9000/api/ws?x=1&token=new");
    }

    #[test]
    fn remote_endpoint_debug_redacts_url_query_and_token() {
        let endpoint = Endpoint::Remote {
            url: "https://hermes.example/hermes?token=from-url".to_owned(),
            token: Some("super-secret".to_owned()),
            headers: BTreeMap::new(),
        };
        let printed = format!("{endpoint:?}");
        assert!(!printed.contains("super-secret"));
        assert!(!printed.contains("from-url"));
        assert!(printed.contains("<redacted>"));
    }

    #[test]
    fn non_http_schemes_are_rejected() {
        assert!(resolve_remote("file:///etc/passwd", None).is_err());
        assert!(resolve_remote("not a url", None).is_err());
    }

    #[test]
    fn attach_must_be_ready_and_carry_protocols() {
        let json =
            r#"{"url":"ws://127.0.0.1:1/api/ws","state":"starting","reason_code":"booting"}"#;
        let info: AttachInfo = serde_json::from_str(json).unwrap();
        let error = validate_attach(info).unwrap_err();
        assert!(error.to_string().contains("starting"));

        let json = r#"{"url":"ws://127.0.0.1:1/api/ws","state":"ready","protocols":["hermes-gateway-v1"]}"#;
        let info: AttachInfo = serde_json::from_str(json).unwrap();
        assert!(validate_attach(info).is_ok());
    }

    #[test]
    fn remote_headers_validate_sanitize_and_redact_values() {
        let target = resolve_remote_with_headers(
            "https://hermes.example/hermes",
            None,
            [
                ("CF-Access-Client-Id".to_owned(), " client-id ".to_owned()),
                (
                    "CF-Access-Client-Secret".to_owned(),
                    "client-secret".to_owned(),
                ),
            ],
        )
        .expect("headers accepted");
        assert_eq!(
            target
                .headers
                .get("CF-Access-Client-Id")
                .map(String::as_str),
            Some("client-id")
        );
        assert_eq!(target.headers.len(), 2);
        let debug = format!("{target:?}");
        assert!(debug.contains("<2 headers>"));
        assert!(!debug.contains("client-secret"));
        assert!(!debug.contains("client-id"));

        let error = normalize_remote_headers([(
            "X-Bad".to_owned(),
            "super-secret-value\r\nInjected: yes".to_owned(),
        )])
        .expect_err("CRLF rejected");
        let message = error.to_string();
        assert!(message.contains("control characters"));
        assert!(message.contains("X-Bad"));
        assert!(message.contains("byte"));
        assert!(!message.contains("super-secret-value"));
        assert!(!message.contains("Injected"));
        let error = normalize_remote_headers([("Host".to_owned(), "evil".to_owned())])
            .expect_err("host override rejected");
        assert!(error.to_string().contains("managed by the transport"));
        let error = normalize_remote_headers([("Sec-WebSocket-Key".to_owned(), "x".to_owned())])
            .expect_err("websocket header rejected");
        assert!(error.to_string().contains("managed by the transport"));
        let error = normalize_remote_headers([
            ("X-Test".to_owned(), "one".to_owned()),
            ("x-test".to_owned(), "two".to_owned()),
        ])
        .expect_err("duplicate rejected");
        assert!(error.to_string().contains("duplicate"));
        let error = normalize_remote_headers([("X-Bad Name".to_owned(), "value".to_owned())])
            .expect_err("bad name rejected");
        assert!(error.to_string().contains("invalid name"));
    }
}
