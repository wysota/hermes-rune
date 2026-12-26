//! Configurable Hermes Cloud / Nous Portal regions and safe Portal-token → gateway-session
//! mapping.
//!
//! Regions come from built-ins (the active gateway and the hosted Nous Portal), a validated JSON
//! configuration overlay (environment JSON, `HERMES_HOME/cloud-regions.json`, or an explicit
//! file), and optional portal discovery (`GET {portal}/api/oauth/regions`). A configured endpoint
//! URL is always normalized and validated: it must be HTTPS (plain HTTP only on loopback), must
//! not contain user-info credentials, query parameters or fragments (so tokens cannot be
//! embedded in a stored URL), and errors never echo the rejected raw URL.
//!
//! Portal/cloud tokens are never blindly replayed against a gateway host. A gateway-region token
//! session is verified through its own `gateway_target`; a Portal token must either target a
//! region that explicitly advertises `supports_socket_ticket` or be exchanged (RFC 8693 at the
//! portal token endpoint) for one Hermes Cloud agent's gateway bearer. Missing capability,
//! unsupported ticket minting and unsupported token exchange all produce clear, secret-free
//! errors.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use url::Url;

use crate::attach::normalize_remote_headers;
use crate::auth::{OAuthTokens, RemoteSession, oauth_session_from_tokens_with_headers};
use crate::error::ProtocolError;
use crate::oauth::{
    DEFAULT_DEVICE_CLIENT_ID, NOUS_PORTAL_BASE_URL, endpoint_url, http_client_with_headers,
    parse_token_response,
};

/// Environment variable containing an inline JSON cloud-region configuration.
pub const CLOUD_REGION_CONFIG_ENV: &str = "HERMES_RUNE_CLOUD_REGIONS";
/// Environment variable naming a JSON cloud-region configuration file.
pub const CLOUD_REGION_CONFIG_FILE_ENV: &str = "HERMES_RUNE_CLOUD_REGIONS_FILE";
/// Portal endpoint that may advertise additional regions (`GET {portal}/api/oauth/regions`).
pub const CLOUD_REGION_PORTAL_PATH: &str = "/api/oauth/regions";
/// Hermes Desktop's public Portal OAuth client id, used for RFC 8693 token exchange.
pub const PORTAL_CLIENT_ID: &str = "hermes-desktop";
/// RFC 8693 token-exchange grant type used by the Portal to mint an agent bearer.
pub const PORTAL_TOKEN_EXCHANGE_GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
/// RFC 8693 access-token subject type.
pub const PORTAL_ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";

/// Where a cloud region's device-flow tokens belong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudRegionKind {
    /// Tokens are issued by (and valid for) the attached gateway itself.
    Gateway,
    /// Tokens are Hermes Portal/cloud credentials that need exchange or a region that supports
    /// gateway socket tickets directly.
    Portal,
}

impl CloudRegionKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Portal => "portal",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "portal" | "portal_cloud" | "portal-cloud" | "cloud" | "nous_portal"
            | "nous-portal" | "nous" => Self::Portal,
            _ => Self::Gateway,
        }
    }
}

/// One selectable cloud-sign-in region. It holds no secret: its `base_url` is validated and its
/// `Debug` output shows only the safe endpoint and non-secret identifiers.
#[derive(Clone, PartialEq, Eq)]
pub struct CloudRegionEndpoint {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub client_id: String,
    pub kind: CloudRegionKind,
    /// True when OAuth tokens from this region can directly mint a gateway socket ticket.
    pub supports_socket_ticket: bool,
}

impl fmt::Debug for CloudRegionEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudRegionEndpoint")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("base_url", &self.base_url)
            .field("client_id", &self.client_id)
            .field("kind", &self.kind)
            .field("supports_socket_ticket", &self.supports_socket_ticket)
            .finish()
    }
}

impl CloudRegionEndpoint {
    /// Parse one validated region object from configuration or a portal response. Accepted
    /// fields are `id`, `label`/`name`, `base_url`/`url`/`endpoint`, `client_id`/`clientId`,
    /// `kind`/`type` and `supports_socket_ticket`/`socket_ticket`/`ws_ticket`.
    pub fn parse_value(value: &Value) -> Result<Self, ProtocolError> {
        let object = value.as_object().ok_or_else(|| {
            ProtocolError::Config("cloud region entry must be a JSON object".to_owned())
        })?;
        let id = normalize_cloud_region_id(
            object.get("id").and_then(Value::as_str).unwrap_or_default(),
        )?;
        let base_raw = object
            .get("base_url")
            .or_else(|| object.get("url"))
            .or_else(|| object.get("endpoint"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProtocolError::Config(format!("cloud region `{id}` is missing base_url"))
            })?;
        let base_url = validate_cloud_region_url(base_raw)?;
        let label = object
            .get("label")
            .or_else(|| object.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(|label| label.chars().take(80).collect::<String>())
            .unwrap_or_else(|| id.clone());
        let kind = object
            .get("kind")
            .or_else(|| object.get("type"))
            .and_then(Value::as_str)
            .map(CloudRegionKind::parse)
            .unwrap_or_else(|| {
                if id == "nous_portal" {
                    CloudRegionKind::Portal
                } else {
                    CloudRegionKind::Gateway
                }
            });
        let supports_socket_ticket = object
            .get("supports_socket_ticket")
            .or_else(|| object.get("supportsSocketTicket"))
            .or_else(|| object.get("supportsWsTicket"))
            .or_else(|| object.get("socket_ticket"))
            .or_else(|| object.get("ws_ticket"))
            .and_then(Value::as_bool)
            .unwrap_or(kind == CloudRegionKind::Gateway);
        let mut client_id = object
            .get("client_id")
            .or_else(|| object.get("clientId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned();
        if client_id.is_empty() && kind == CloudRegionKind::Portal {
            client_id = DEFAULT_DEVICE_CLIENT_ID.to_owned();
        }
        Ok(Self {
            id,
            label,
            base_url,
            client_id,
            kind,
            supports_socket_ticket,
        })
    }

    /// Client id for device-code requests: explicit region config wins, otherwise the gateway
    /// provider name (or the upstream default for blank providers).
    pub fn client_id_for_provider(&self, provider: &str) -> String {
        let configured = self.client_id.trim();
        if !configured.is_empty() {
            return configured.to_owned();
        }
        let provider = provider.trim();
        if provider.is_empty() {
            DEFAULT_DEVICE_CLIENT_ID.to_owned()
        } else {
            provider.to_owned()
        }
    }
}

/// Directory of selectable cloud regions with safe resolution and overlays.
#[derive(Debug, Clone, Default)]
pub struct CloudRegionDirectory {
    regions: Vec<CloudRegionEndpoint>,
}

impl CloudRegionDirectory {
    /// Built-in regions for the attached gateway and the hosted Nous Portal.
    pub fn builtin(gateway_url: &str) -> Result<Self, ProtocolError> {
        let gateway_base = validate_cloud_region_url(gateway_url)?;
        let portal_base = validate_cloud_region_url(NOUS_PORTAL_BASE_URL)?;
        Ok(Self {
            regions: vec![
                CloudRegionEndpoint {
                    id: "gateway".to_owned(),
                    label: "Gateway".to_owned(),
                    base_url: gateway_base,
                    client_id: String::new(),
                    kind: CloudRegionKind::Gateway,
                    supports_socket_ticket: true,
                },
                CloudRegionEndpoint {
                    id: "nous_portal".to_owned(),
                    label: "Nous Portal".to_owned(),
                    base_url: portal_base,
                    client_id: DEFAULT_DEVICE_CLIENT_ID.to_owned(),
                    kind: CloudRegionKind::Portal,
                    supports_socket_ticket: false,
                },
            ],
        })
    }

    /// Build the directory from explicit sources: built-ins, an optional portal base URL
    /// override (`HERMES_PORTAL_BASE_URL`/`NOUS_PORTAL_BASE_URL`), and optional JSON config.
    pub fn from_sources(
        gateway_url: &str,
        config_json: Option<&str>,
        portal_override: Option<&str>,
    ) -> Result<Self, ProtocolError> {
        let mut directory = Self::builtin(gateway_url)?;
        if let Some(raw) = portal_override.map(str::trim).filter(|raw| !raw.is_empty()) {
            let base_url = validate_cloud_region_url(raw)?;
            if let Some(portal) = directory
                .regions
                .iter_mut()
                .find(|region| region.id == "nous_portal")
            {
                portal.base_url = base_url;
            }
        }
        if let Some(raw) = config_json.map(str::trim).filter(|raw| !raw.is_empty()) {
            let rows = parse_cloud_regions_config(raw)?;
            directory.overlay(rows)?;
        }
        Ok(directory)
    }

    /// Load overrides from the environment and the optional Hermes config file:
    /// `HERMES_PORTAL_BASE_URL`/`NOUS_PORTAL_BASE_URL`, `HERMES_RUNE_CLOUD_REGIONS` (inline JSON)
    /// or `HERMES_RUNE_CLOUD_REGIONS_FILE`, falling back to `$HERMES_HOME/cloud-regions.json`.
    pub fn from_environment(gateway_url: &str) -> Result<Self, ProtocolError> {
        let portal_override = std::env::var("HERMES_PORTAL_BASE_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("NOUS_PORTAL_BASE_URL")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            });
        let inline = std::env::var(CLOUD_REGION_CONFIG_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty());
        let config = if let Some(inline) = inline {
            Some(inline)
        } else {
            let explicit = std::env::var(CLOUD_REGION_CONFIG_FILE_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_file());
            let path = explicit.or_else(default_cloud_regions_config_path);
            match path {
                Some(path) if path.is_file() => {
                    Some(std::fs::read_to_string(&path).map_err(|_| {
                        ProtocolError::Config(
                            "could not read the cloud region configuration file".to_owned(),
                        )
                    })?)
                }
                _ => None,
            }
        };
        Self::from_sources(gateway_url, config.as_deref(), portal_override.as_deref())
    }

    /// Add/replace entries from a JSON config string.
    pub fn with_config_json(mut self, raw: &str) -> Result<Self, ProtocolError> {
        let rows = parse_cloud_regions_config(raw)?;
        self.overlay(rows)?;
        Ok(self)
    }

    /// Add/replace entries discovered from a portal response.
    pub fn with_portal_discovery(mut self, value: &Value) -> Result<Self, ProtocolError> {
        let rows = parse_cloud_regions_value(value)?;
        self.overlay(rows)?;
        Ok(self)
    }

    /// Adds regions discovered from a portal (see `fetch_cloud_regions_from_portal`). Rows replace
    /// entries with the same id and are validated like config rows.
    pub fn with_discovered_regions(
        mut self,
        rows: Vec<CloudRegionEndpoint>,
    ) -> Result<Self, ProtocolError> {
        self.overlay(rows)?;
        Ok(self)
    }

    pub fn regions(&self) -> &[CloudRegionEndpoint] {
        &self.regions
    }

    /// Resolve a region id (including built-in aliases such as `portal` or `nous-portal`).
    pub fn resolve(&self, id: &str) -> Result<&CloudRegionEndpoint, ProtocolError> {
        let normalized = normalize_cloud_region_id(id)?;
        if let Some(region) = self.regions.iter().find(|region| region.id == normalized) {
            return Ok(region);
        }
        let canonical = match normalized.as_str() {
            "portal" | "nous" | "nous-portal" | "cloud" => "nous_portal",
            other => other,
        };
        self.regions
            .iter()
            .find(|region| region.id == canonical)
            .ok_or_else(|| ProtocolError::Config(format!("unknown cloud region `{canonical}`")))
    }

    fn overlay(&mut self, rows: Vec<CloudRegionEndpoint>) -> Result<(), ProtocolError> {
        let mut seen = HashSet::new();
        for row in &rows {
            if !seen.insert(row.id.clone()) {
                return Err(ProtocolError::Config(format!(
                    "duplicate cloud region id `{}`",
                    row.id
                )));
            }
        }
        for row in rows {
            if let Some(existing) = self.regions.iter_mut().find(|region| region.id == row.id) {
                *existing = row;
            } else {
                self.regions.push(row);
            }
        }
        Ok(())
    }
}

/// Normalize and validate a configurable cloud-region endpoint URL. The returned string carries
/// no trailing slash, query, fragment or user-info and is safe to persist and display. Errors
/// never echo the raw input.
pub fn validate_cloud_region_url(raw: &str) -> Result<String, ProtocolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProtocolError::Config(
            "cloud region endpoint URL is empty".to_owned(),
        ));
    }
    if trimmed
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(ProtocolError::Config(
            "cloud region endpoint URL contains whitespace or control characters".to_owned(),
        ));
    }
    let mut parsed = Url::parse(trimmed)
        .map_err(|_| ProtocolError::Config("cloud region endpoint URL is not valid".to_owned()))?;
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        return Err(ProtocolError::Config(
            "cloud region endpoint URL must use https (or http on loopback)".to_owned(),
        ));
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(ProtocolError::Config(
            "cloud region endpoint URL must not include credentials, query parameters or fragments"
                .to_owned(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ProtocolError::Config("cloud region endpoint URL has no host".to_owned()))?
        .to_owned();
    if scheme == "http" && !is_loopback_host(&host) {
        return Err(ProtocolError::Config(
            "cloud region endpoint URL must use https outside loopback".to_owned(),
        ));
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    let trimmed_path = parsed.path().trim_end_matches('/').to_owned();
    parsed.set_path(if trimmed_path.is_empty() {
        "/"
    } else {
        &trimmed_path
    });
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

/// Parse a cloud-region JSON config (`[{...}]` or `{"regions":[...]}`).
pub fn parse_cloud_regions_config(raw: &str) -> Result<Vec<CloudRegionEndpoint>, ProtocolError> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|_| ProtocolError::Config("cloud regions config is not valid JSON".to_owned()))?;
    parse_cloud_regions_value(&value)
}

/// Load cloud-region JSON config from a file.
pub fn load_cloud_regions_config(path: &Path) -> Result<Vec<CloudRegionEndpoint>, ProtocolError> {
    let raw = std::fs::read_to_string(path).map_err(|error| {
        ProtocolError::Config(format!(
            "could not read the cloud region configuration file ({}): {error}",
            path.display()
        ))
    })?;
    parse_cloud_regions_config(&raw)
}

/// Discover additional regions from a Hermes Portal (`GET {portal}/api/oauth/regions`).
pub fn fetch_cloud_regions_from_portal(
    portal_base_url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<CloudRegionEndpoint>, ProtocolError> {
    let base_url = validate_cloud_region_url(portal_base_url)?;
    let url = endpoint_url(&base_url, CLOUD_REGION_PORTAL_PATH)?.to_string();
    let headers = normalize_remote_headers(headers)?;
    let client = http_client_with_headers(&headers, "cloud region discovery")?;
    let response = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach the cloud portal for region discovery: {error}"
            ))
        })?;
    let status = response.status();
    let text = response.text().map_err(|_| {
        ProtocolError::Transport(
            "Cloud portal returned an unreadable region discovery response".to_owned(),
        )
    })?;
    let parsed = serde_json::from_str::<Value>(&text).ok();
    if !status.is_success() {
        let code = status.as_u16();
        let detail = parsed
            .as_ref()
            .map(cloud_json_detail)
            .unwrap_or_else(|| text.trim().chars().take(200).collect());
        return Err(if code == 408 || code == 429 || code >= 500 {
            ProtocolError::Transport(format!(
                "Cloud portal is temporarily unavailable for region discovery (HTTP {code}): {detail}"
            ))
        } else {
            ProtocolError::Auth(format!(
                "Cloud portal refused region discovery (HTTP {code}): {detail}"
            ))
        });
    }
    let value = parsed.ok_or_else(|| {
        ProtocolError::Transport(
            "Cloud portal returned an invalid region discovery response".to_owned(),
        )
    })?;
    parse_cloud_regions_value(&value)
}

/// RFC 8693 token exchange at `{portal}/api/oauth/token`: exchange a Portal access token for one
/// Hermes Cloud agent's gateway bearer. The returned token set has no refresh token (callers
/// re-exchange on expiry) and is redacted in `Debug`. Errors never include the subject token.
pub fn exchange_portal_token_for_agent(
    portal_base_url: &str,
    portal_access_token: &str,
    agent_id: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    let token = portal_access_token.trim();
    if token.is_empty() {
        return Err(ProtocolError::Auth(
            "Portal token exchange needs an access token.".to_owned(),
        ));
    }
    let agent = agent_id.trim();
    if agent.is_empty() {
        return Err(ProtocolError::Config(
            "Portal token exchange needs a Hermes Cloud agent id.".to_owned(),
        ));
    }
    let base_url = validate_cloud_region_url(portal_base_url)?;
    let url = endpoint_url(&base_url, "/api/oauth/token")?.to_string();
    let headers = normalize_remote_headers(headers)?;
    let client = http_client_with_headers(&headers, "cloud gateway token exchange")?;
    let audience = format!("agent:{agent}");
    let response = client
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[
            ("grant_type", PORTAL_TOKEN_EXCHANGE_GRANT),
            ("client_id", PORTAL_CLIENT_ID),
            ("subject_token", token),
            ("subject_token_type", PORTAL_ACCESS_TOKEN_TYPE),
            ("audience", audience.as_str()),
        ])
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach the cloud portal token exchange: {error}"
            ))
        })?;
    let status = response.status();
    let text = response.text().map_err(|_| {
        ProtocolError::Transport(
            "Cloud portal returned an unreadable token exchange response".to_owned(),
        )
    })?;
    let parsed = serde_json::from_str::<Value>(&text).ok();
    if !status.is_success() {
        let code = status.as_u16();
        let detail = parsed
            .as_ref()
            .map(cloud_json_detail)
            .unwrap_or_else(|| text.trim().chars().take(200).collect())
            .replace(token, "<redacted>");
        return Err(match code {
            401 | 403 => ProtocolError::Auth(format!(
                "Cloud portal rejected the token exchange (HTTP {code}): {detail}"
            )),
            408 | 429 | 500..=599 => ProtocolError::Transport(format!(
                "Cloud portal is temporarily unavailable during token exchange (HTTP {code}): {detail}"
            )),
            _ => ProtocolError::Auth(format!(
                "Cloud region does not support Portal token exchange for gateway sessions (HTTP {code}): {detail}"
            )),
        });
    }
    let value = parsed.ok_or_else(|| {
        ProtocolError::Transport(
            "Cloud portal returned an invalid token exchange response".to_owned(),
        )
    })?;
    let mut tokens = parse_token_response(&value, None)?;
    if tokens.expires_at <= 0.0
        && let Some(expires_in) = value
            .get("expires_in")
            .or_else(|| value.get("expiresIn"))
            .and_then(Value::as_f64)
            .filter(|seconds| *seconds > 0.0)
    {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        tokens.expires_at = now + expires_in;
    }
    // Agent bearers are minted by exchange and have no refresh token; never retain one.
    tokens.refresh_token.clear();
    tokens.provider = "hermes-cloud-agent".to_owned();
    if tokens.user_id.is_empty() {
        tokens.user_id = agent.to_owned();
    }
    Ok(tokens)
}

/// Map cloud-sign-in tokens onto a verified gateway [`RemoteSession`].
///
/// * Gateway regions (or Portal-configured regions that explicitly advertise socket-ticket
///   support) keep tokens on the same origin they were issued by and verify that the endpoint
///   can mint a socket ticket.
/// * Portal/cloud regions never replay Portal tokens as gateway credentials. A Hermes Cloud
///   agent id triggers an RFC 8693 exchange for that agent's gateway bearer; without one the
///   result is a clear error telling the user to select a Gateway region or connect a cloud
///   agent.
/// * A gateway/portal endpoint that cannot mint socket tickets produces a clear, secret-free
///   capability error instead of a raw 404.
pub fn map_cloud_tokens_to_gateway_session(
    region: &CloudRegionEndpoint,
    gateway_url: &str,
    tokens: OAuthTokens,
    agent_id: Option<&str>,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<RemoteSession, ProtocolError> {
    let gateway_base = validate_cloud_region_url(gateway_url)?;
    let headers: Vec<(String, String)> = headers.into_iter().collect();
    if region.kind == CloudRegionKind::Gateway && !region.supports_socket_ticket {
        return Err(cloud_ticket_unsupported(region));
    }
    if region.kind == CloudRegionKind::Gateway || region.supports_socket_ticket {
        if cloud_origin(&region.base_url)? != cloud_origin(&gateway_base)? {
            return Err(ProtocolError::Config(format!(
                "Cloud region `{}` tokens cannot be mapped to a different gateway host.",
                region.label
            )));
        }
        let session = oauth_session_from_tokens_with_headers(
            &region.base_url,
            tokens,
            headers.iter().cloned(),
        )?;
        session
            .gateway_target()
            .map_err(|error| map_socket_ticket_failure(region, error))?;
        return Ok(session);
    }
    let Some(agent_id) = agent_id.map(str::trim).filter(|value| !value.is_empty()) else {
        return Err(ProtocolError::Auth(format!(
            "Cloud region `{}` returned Portal tokens that cannot mint a gateway socket ticket directly; connect a Hermes Cloud agent (agent id) or choose the Gateway region.",
            region.label
        )));
    };
    let exchanged = exchange_portal_token_for_agent(
        &region.base_url,
        &tokens.access_token,
        agent_id,
        headers.iter().cloned(),
    )?;
    let session =
        oauth_session_from_tokens_with_headers(&gateway_base, exchanged, headers.iter().cloned())?;
    session
        .gateway_target()
        .map_err(|error| map_socket_ticket_failure(region, error))?;
    Ok(session)
}

fn normalize_cloud_region_id(raw: &str) -> Result<String, ProtocolError> {
    let id = raw.trim().to_ascii_lowercase();
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        || !id
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
    {
        return Err(ProtocolError::Config(
            "cloud region id must be 1-64 lowercase letters, digits, `-` or `_`".to_owned(),
        ));
    }
    Ok(id)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]"
    )
}

fn cloud_origin(url: &str) -> Result<String, ProtocolError> {
    let parsed = Url::parse(url)
        .map_err(|_| ProtocolError::Config("cloud region endpoint URL is not valid".to_owned()))?;
    Ok(parsed.origin().ascii_serialization())
}

fn parse_cloud_regions_value(value: &Value) -> Result<Vec<CloudRegionEndpoint>, ProtocolError> {
    let items = match value {
        Value::Array(items) => items,
        Value::Object(object) => {
            object
                .get("regions")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    ProtocolError::Config(
                        "cloud region response must contain a `regions` array".to_owned(),
                    )
                })?
        }
        _ => {
            return Err(ProtocolError::Config(
                "cloud region response must be a list or `{regions:[...]}`".to_owned(),
            ));
        }
    };
    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let row = CloudRegionEndpoint::parse_value(item)?;
        if !seen.insert(row.id.clone()) {
            return Err(ProtocolError::Config(format!(
                "duplicate cloud region id `{}`",
                row.id
            )));
        }
        rows.push(row);
    }
    Ok(rows)
}

fn cloud_json_detail(value: &Value) -> String {
    for key in ["error_description", "detail", "message", "error"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return text.chars().take(200).collect();
            }
        }
    }
    value.to_string().chars().take(200).collect()
}

fn cloud_ticket_unsupported(region: &CloudRegionEndpoint) -> ProtocolError {
    ProtocolError::Auth(format!(
        "Cloud region `{}` does not advertise gateway socket-ticket support; choose a Gateway region or a region configured with supports_socket_ticket.",
        region.label
    ))
}

fn map_socket_ticket_failure(region: &CloudRegionEndpoint, error: ProtocolError) -> ProtocolError {
    let lower = error.to_string().to_ascii_lowercase();
    if lower.contains("http 404") || lower.contains("http 405") || lower.contains("not found") {
        ProtocolError::Auth(format!(
            "Cloud region `{}` does not support gateway socket tickets; choose a Gateway region or connect a Hermes Cloud agent.",
            region.label
        ))
    } else {
        error
    }
}

fn default_cloud_regions_config_path() -> Option<PathBuf> {
    let home = std::env::var_os("HERMES_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".hermes")))?;
    Some(home.join("cloud-regions.json"))
}

#[cfg(test)]
mod discovered_region_tests {
    use super::*;

    fn portal_row(id: &str, label: &str) -> CloudRegionEndpoint {
        CloudRegionEndpoint {
            id: id.to_owned(),
            label: label.to_owned(),
            base_url: "https://eu.portal.example".to_owned(),
            client_id: "eu-client".to_owned(),
            kind: CloudRegionKind::Portal,
            supports_socket_ticket: false,
        }
    }

    #[test]
    fn discovered_regions_extend_the_builtin_directory_and_replace_same_ids() {
        let directory = CloudRegionDirectory::builtin("https://gateway.example/hermes").unwrap();
        let directory = directory
            .with_discovered_regions(vec![portal_row("eu-west", "EU West")])
            .unwrap();
        assert_eq!(directory.resolve("eu-west").unwrap().label, "EU West");
        assert!(directory.resolve("gateway").is_ok());
        assert!(directory.resolve("nous_portal").is_ok());

        let directory = directory
            .with_discovered_regions(vec![portal_row("eu-west", "EU West (renamed)")])
            .unwrap();
        assert_eq!(
            directory.resolve("eu-west").unwrap().label,
            "EU West (renamed)"
        );
        assert_eq!(
            directory
                .regions()
                .iter()
                .filter(|region| region.id == "eu-west")
                .count(),
            1,
            "same id replaces the entry"
        );
    }

    #[test]
    fn discovered_rows_with_duplicate_ids_are_rejected() {
        let directory = CloudRegionDirectory::builtin("https://gateway.example/hermes").unwrap();
        let rows = vec![portal_row("eu-west", "A"), portal_row("eu-west", "B")];
        assert!(directory.with_discovered_regions(rows).is_err());
    }
}
