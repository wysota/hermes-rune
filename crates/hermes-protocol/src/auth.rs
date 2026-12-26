//! Remote gateway sign-in for password-protected Hermes Webapp/gateway deployments.
//!
//! Flow (matches the browser-hosted Hermes Desktop):
//! 1. `GET  {base}/api/status` → whether authentication is required.
//! 2. `GET  {base}/api/auth/providers` → interactive providers and whether they support password login.
//! 3. `POST {base}/auth/password-login` `{provider, username, password}` → session cookies.
//! 4. `POST {base}/api/auth/ws-ticket` (cookie-authenticated) → one-use ticket.
//! 5. Dial `ws(s)://{base}/api/ws?ticket=…`.
//!
//! Basic-auth gateways sign session cookies with a per-process secret unless the operator sets
//! `HERMES_DASHBOARD_BASIC_AUTH_SECRET`, so restarting the gateway invalidates the cookie jar.
//! [`RemoteSession`] therefore keeps the login (provider, username, password) in memory for this
//! process only and transparently signs in again on a 401/403 before retrying a ticket mint or a
//! session-list request. Credentials are never logged, displayed, or written to disk.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::cookie::Jar;
use reqwest::header::{AUTHORIZATION, HeaderValue};
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::attach::{Endpoint, GatewayTarget, LocalGatewayAccess, normalize_remote_headers};
use crate::error::ProtocolError;
use crate::model::{NON_CHAT_SESSION_SOURCES, PaginatedSessions, SessionSearchResult};
use crate::oauth::refresh_native_tokens;

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// Upper bound for one media file fetched into memory for inline rendering.
pub const MAX_MEDIA_BYTES: usize = 24 * 1024 * 1024;

/// One interactive sign-in method advertised by a gateway's `/api/auth/providers` endpoint (or
/// a provider name in `/api/status` `auth_providers`). `supports_password` selects the classic
/// username/password card; `supports_oauth` (or any non-password provider) selects the browser
/// OAuth flow. Both flags are parsed leniently from snake_case or camelCase fields.
#[derive(Debug, Clone, Default)]
pub struct AuthProvider {
    pub name: String,
    pub display_name: String,
    pub supports_password: bool,
    pub supports_oauth: bool,
    /// Optional gateway-provided login page/authorization URL, when advertised.
    pub login_url: Option<String>,
    pub description: String,
}

impl AuthProvider {
    pub fn label(&self) -> &str {
        if self.display_name.trim().is_empty() {
            &self.name
        } else {
            &self.display_name
        }
    }

    /// True when this provider needs the browser OAuth flow rather than a password card.
    pub fn uses_oauth(&self) -> bool {
        self.supports_oauth || !self.supports_password
    }

    fn from_value(value: &serde_json::Value) -> Option<Self> {
        let text = |keys: &[&str]| -> Option<String> {
            keys.iter().find_map(|key| {
                value
                    .get(*key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            })
        };
        let boolean = |keys: &[&str]| -> Option<bool> {
            keys.iter()
                .find_map(|key| value.get(*key).and_then(serde_json::Value::as_bool))
        };
        if let Some(name) = value.as_str() {
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            let supports_password = name.eq_ignore_ascii_case("basic");
            return Some(Self {
                name: name.to_owned(),
                display_name: String::new(),
                supports_password,
                supports_oauth: !supports_password,
                login_url: None,
                description: String::new(),
            });
        }
        let object = value.as_object()?;
        let _ = object;
        let name = text(&["name", "id", "provider"])?;
        let supports_password = boolean(&[
            "supports_password",
            "supportsPassword",
            "password",
            "password_login",
        ])
        .unwrap_or_else(|| name.eq_ignore_ascii_case("basic"));
        let supports_oauth = boolean(&[
            "supports_oauth",
            "supportsOAuth",
            "oauth",
            "oauth_login",
            "browser_sign_in",
        ])
        .unwrap_or(!supports_password);
        Some(Self {
            name,
            display_name: text(&["display_name", "displayName", "label"]).unwrap_or_default(),
            supports_password,
            supports_oauth,
            login_url: text(&["login_url", "loginUrl", "authorize_url", "url"]),
            description: text(&["description", "detail"]).unwrap_or_default(),
        })
    }
}

impl<'de> Deserialize<'de> for AuthProvider {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        AuthProvider::from_value(&value)
            .ok_or_else(|| serde::de::Error::custom("auth provider must name a provider"))
    }
}

/// Result of probing a remote gateway before attempting to dial its WebSocket.
#[derive(Debug, Clone)]
pub struct RemoteAuthInfo {
    /// Normalised HTTP(S) base, including any reverse-proxy prefix, without a trailing slash.
    pub base_url: String,
    pub display_host: String,
    pub auth_required: bool,
    /// Capability flows advertised by `/api/status` (for example `native_pkce`).
    pub auth_flows: Vec<String>,
    pub providers: Vec<AuthProvider>,
}

impl RemoteAuthInfo {
    pub fn password_provider(&self) -> Option<&AuthProvider> {
        self.providers
            .iter()
            .find(|provider| provider.supports_password && provider.name == "basic")
            .or_else(|| {
                self.providers
                    .iter()
                    .find(|provider| provider.supports_password)
            })
    }

    /// True when the gateway advertises the RFC 8252 native browser flow (`native_pkce` in
    /// `/api/status` `auth_flows`).
    pub fn supports_native_oauth(&self) -> bool {
        self.auth_flows
            .iter()
            .any(|flow| flow.trim().eq_ignore_ascii_case("native_pkce"))
    }

    /// The provider that should drive the browser OAuth flow, if any.
    pub fn oauth_provider(&self) -> Option<&AuthProvider> {
        self.providers
            .iter()
            .find(|provider| provider.uses_oauth() && !provider.name.trim().is_empty())
    }

    /// True when at least one browser/OAuth or password sign-in method is advertised.
    pub fn supports_interactive_sign_in(&self) -> bool {
        self.providers
            .iter()
            .any(|provider| provider.supports_password || provider.uses_oauth())
    }

    pub fn provider_names(&self) -> String {
        let names: Vec<&str> = self
            .providers
            .iter()
            .map(|provider| provider.label())
            .collect();
        if names.is_empty() {
            "unknown provider".to_owned()
        } else {
            names.join(", ")
        }
    }
}

#[derive(Deserialize)]
struct StatusBody {
    #[serde(default)]
    auth_required: bool,
    #[serde(default)]
    auth_flows: Vec<String>,
}

#[derive(Deserialize)]
struct ProvidersBody {
    #[serde(default, deserialize_with = "deserialize_providers")]
    providers: Vec<AuthProvider>,
}

fn deserialize_providers<'de, D>(deserializer: D) -> Result<Vec<AuthProvider>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(values.iter().filter_map(AuthProvider::from_value).collect())
}

#[derive(Deserialize)]
struct TicketBody {
    #[serde(default)]
    ticket: String,
}

/// Login retained in process memory so a restarted gateway (or an expired cookie) can be
/// re-authenticated without showing the sign-in card again. Its `Debug` output is redacted.
#[derive(Clone)]
struct StoredLogin {
    provider: String,
    username: String,
    password: String,
}

impl fmt::Debug for StoredLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredLogin")
            .field("provider", &self.provider)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Which kind of credential a [`RemoteSession`] keeps in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    Password,
    OAuth,
    ImportedCookies,
}

/// Tokens returned by the gateway's RFC 8252 `/auth/native/token` and `/auth/native/refresh`
/// endpoints. Kept only in process memory; `Debug` redacts the secrets.
#[derive(Clone, Default)]
pub struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: f64,
    pub provider: String,
    pub user_id: String,
    pub login_id: String,
}

impl fmt::Debug for OAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokens")
            .field("provider", &self.provider)
            .field("expires_at", &self.expires_at)
            .field("access_token", &"<redacted>")
            .field("refresh_token", &"<redacted>")
            .field("user_id", &self.user_id)
            .field("login_id", &self.login_id)
            .finish()
    }
}

/// The single in-memory credential model behind every remote session.
#[derive(Clone)]
enum SessionCredentials {
    Password(StoredLogin),
    OAuth(OAuthTokens),
    ImportedCookies,
}

impl fmt::Debug for SessionCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password(login) => f.debug_tuple("Password").field(login).finish(),
            Self::OAuth(tokens) => f.debug_tuple("OAuth").field(tokens).finish(),
            Self::ImportedCookies => f.write_str("ImportedCookies"),
        }
    }
}

/// A signed-in remote gateway: cookie-jar HTTP client plus in-memory credentials for transparent
/// re-authentication. Every dial mints a fresh one-use WebSocket ticket.
pub struct RemoteSession {
    base_url: String,
    display_host: String,
    jar: Arc<Jar>,
    client: Mutex<reqwest::blocking::Client>,
    credentials: Mutex<SessionCredentials>,
    headers: Mutex<BTreeMap<String, String>>,
    /// Serializes OAuth token refreshes so concurrent workers never replay one rotating
    /// refresh token (or race each other while swapping the bearer header).
    refresh_lock: Mutex<()>,
}

impl fmt::Debug for RemoteSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let credentials = self
            .credentials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let headers = self
            .headers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f.debug_struct("RemoteSession")
            .field("base_url", &self.base_url)
            .field("display_host", &self.display_host)
            .field("client", &"<cookie session>")
            .field("headers", &format_args!("<{} headers>", headers.len()))
            .field("credentials", &*credentials)
            .finish()
    }
}

/// Internal HTTP failure classification: only `Auth` is allowed to trigger a re-login or reset
/// the UI back to the sign-in card. Network errors and 5xx/429 answers stay retryable `Other`.
enum HttpFailure {
    Auth,
    Other(ProtocolError),
}

fn oauth_tokens_expiring(tokens: &OAuthTokens) -> bool {
    if tokens.expires_at <= 0.0 {
        return false;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0);
    now >= tokens.expires_at - 60.0
}

impl RemoteSession {
    /// Normalised HTTP(S) base URL (prefix included, no trailing slash).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn display_host(&self) -> &str {
        &self.display_host
    }

    fn headers_snapshot(&self) -> BTreeMap<String, String> {
        self.headers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn custom_headers(&self) -> BTreeMap<String, String> {
        self.headers_snapshot()
    }

    pub fn credential_kind(&self) -> CredentialKind {
        match &*self
            .credentials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            SessionCredentials::Password(_) => CredentialKind::Password,
            SessionCredentials::OAuth(_) => CredentialKind::OAuth,
            SessionCredentials::ImportedCookies => CredentialKind::ImportedCookies,
        }
    }

    fn can_retry_auth(&self) -> bool {
        self.credential_kind() != CredentialKind::ImportedCookies
    }

    fn current_client(&self) -> reqwest::blocking::Client {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn current_client_and_access_token(&self) -> (reqwest::blocking::Client, Option<String>) {
        let client = self.current_client();
        let access_token = {
            let guard = self
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &*guard {
                SessionCredentials::OAuth(tokens) => Some(tokens.access_token.clone()),
                _ => None,
            }
        };
        (client, access_token)
    }

    fn install_client(&self, client: reqwest::blocking::Client) {
        *self
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = client;
    }

    /// Sign in again with the in-memory credentials and replace the HTTP client. Password
    /// sessions replay the in-memory login; OAuth sessions rotate their refresh token once.
    /// `rejected_access_token` is the bearer the failing request was actually sent with; when
    /// another worker already rotated it we reuse the new token instead of refreshing again.
    /// Returns `Auth` only when the gateway actually rejects the credentials; transport/5xx
    /// failures stay retryable.
    fn reauthenticate(&self, rejected_access_token: Option<&str>) -> Result<(), ProtocolError> {
        let (login, oauth) = {
            let guard = self
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &*guard {
                SessionCredentials::Password(login) => (Some(login.clone()), false),
                SessionCredentials::OAuth(_) => (None, true),
                SessionCredentials::ImportedCookies => {
                    return Err(ProtocolError::Auth(
                        "Remote sign-in expired or was rejected. Sign in again.".to_owned(),
                    ));
                }
            }
        };
        if oauth {
            let rejected = match rejected_access_token {
                Some(token) => token.to_owned(),
                None => {
                    let guard = self
                        .credentials
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    match &*guard {
                        SessionCredentials::OAuth(tokens) => tokens.access_token.clone(),
                        _ => String::new(),
                    }
                }
            };
            return self.refresh_oauth_tokens(&rejected, true);
        }
        let Some(login) = login else {
            return Err(ProtocolError::Auth(
                "Remote sign-in expired or was rejected. Sign in again.".to_owned(),
            ));
        };
        let headers = self.headers_snapshot();
        let client = http_client_with_jar_auth_headers(
            Some(self.jar.clone()),
            None,
            if headers.is_empty() {
                None
            } else {
                Some(&headers)
            },
        )?;
        password_login_with_client(
            &client,
            &self.base_url,
            &self.display_host,
            &login.provider,
            &login.username,
            &login.password,
        )?;
        self.install_client(client);
        Ok(())
    }

    /// Refresh an OAuth session's tokens at `/auth/native/refresh`, swap the bearer header on the
    /// HTTP client and keep the rest of the in-memory credential model intact. A failed refresh
    /// is an `Auth` refusal; the gateway is never asked with the rejected token again.
    /// `observed_access_token` is the token the caller saw before waiting for the refresh lock;
    /// `rejected` is true for a 401/403 retry (always refresh when that token is still current),
    /// false for proactive near-expiry refreshes (skip if another worker already made it fresh).
    fn refresh_oauth_tokens(
        &self,
        observed_access_token: &str,
        rejected: bool,
    ) -> Result<(), ProtocolError> {
        let _refresh_guard = self
            .refresh_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old = {
            let guard = self
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &*guard {
                SessionCredentials::OAuth(tokens) => tokens.clone(),
                _ => {
                    return Err(ProtocolError::Auth(
                        "This session has no OAuth credentials to refresh.".to_owned(),
                    ));
                }
            }
        };
        if old.access_token != observed_access_token {
            return Ok(());
        }
        if !rejected && !oauth_tokens_expiring(&old) {
            return Ok(());
        }
        let headers = self.headers_snapshot();
        let refreshed = refresh_native_tokens(
            &self.base_url,
            &old.refresh_token,
            headers.iter().map(|(k, v)| (k.clone(), v.clone())),
        )?;
        let merged = OAuthTokens {
            access_token: refreshed.access_token,
            refresh_token: if refreshed.refresh_token.is_empty() {
                old.refresh_token
            } else {
                refreshed.refresh_token
            },
            expires_at: if refreshed.expires_at > 0.0 {
                refreshed.expires_at
            } else {
                old.expires_at
            },
            provider: if refreshed.provider.is_empty() {
                old.provider
            } else {
                refreshed.provider
            },
            user_id: if refreshed.user_id.is_empty() {
                old.user_id
            } else {
                refreshed.user_id
            },
            login_id: if refreshed.login_id.is_empty() {
                old.login_id
            } else {
                refreshed.login_id
            },
        };
        let client = http_client_with_jar_auth_headers(
            Some(self.jar.clone()),
            Some(&merged.access_token),
            if headers.is_empty() {
                None
            } else {
                Some(&headers)
            },
        )?;
        {
            let mut guard = self
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = SessionCredentials::OAuth(merged);
        }
        self.install_client(client);
        Ok(())
    }

    /// Attach validated custom request headers (Cloudflare Access, deployment proxy) to every
    /// HTTP call and ticket mint, rebuilding the blocking client with the same cookies/bearer.
    pub fn with_headers(
        self,
        headers: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, ProtocolError> {
        self.set_headers(headers)?;
        Ok(self)
    }

    /// Replace custom request headers at runtime (Settings → Connection), rebuilding the HTTP
    /// client with the same cookies/bearer. Header values stay in memory and are redacted in
    /// `Debug`.
    pub fn set_headers(
        &self,
        headers: impl IntoIterator<Item = (String, String)>,
    ) -> Result<(), ProtocolError> {
        let headers = normalize_remote_headers(headers)?;
        let bearer = {
            let guard = self
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &*guard {
                SessionCredentials::OAuth(tokens) => Some(tokens.access_token.clone()),
                _ => None,
            }
        };
        let client = http_client_with_jar_auth_headers(
            Some(self.jar.clone()),
            bearer.as_deref(),
            if headers.is_empty() {
                None
            } else {
                Some(&headers)
            },
        )?;
        *self
            .headers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = headers;
        self.install_client(client);
        Ok(())
    }

    /// Proactively rotate an OAuth access token that is at or near its advertised expiry (60 s
    /// skew, mirroring the Desktop client). Unknown expiry waits for a 401 to rotate before use.
    fn prepare_auth(&self) -> Result<(), ProtocolError> {
        let expiring = {
            let guard = self
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &*guard {
                SessionCredentials::OAuth(tokens) if oauth_tokens_expiring(tokens) => {
                    Some(tokens.access_token.clone())
                }
                _ => None,
            }
        };
        if let Some(observed) = expiring {
            self.refresh_oauth_tokens(&observed, false)?;
        }
        Ok(())
    }

    /// Read one page of the authoritative launch-profile session list. A cookie rejected by a
    /// restarted gateway is renewed once from the in-memory login before giving up.
    pub fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<PaginatedSessions, ProtocolError> {
        self.list_sessions_for_profile(limit, offset, None)
    }

    /// Read one page of the authoritative session list for `profile` (`None`/`"default"` uses
    /// the launch profile, any named profile adds `&profile=` like Hermes Desktop's REST route).
    pub fn list_sessions_for_profile(
        &self,
        limit: usize,
        offset: usize,
        profile: Option<&str>,
    ) -> Result<PaginatedSessions, ProtocolError> {
        self.prepare_auth()?;
        for attempt in 0..2 {
            let (client, rejected_access_token) = self.current_client_and_access_token();
            match list_sessions_with(&client, &self.base_url, None, limit, offset, profile) {
                Ok(page) => return Ok(page),
                Err(HttpFailure::Auth) if attempt == 0 && self.can_retry_auth() => {
                    self.reauthenticate(rejected_access_token.as_deref())?;
                }
                Err(HttpFailure::Auth) => return Err(auth_expired()),
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(auth_expired())
    }

    /// Full-text session search over the gateway's REST `/api/sessions/search` route. Uses the
    /// same cookies/bearer/custom headers as every other session request and renews an expired
    /// session once before giving up.
    pub fn search_sessions(
        &self,
        query: &str,
        limit: usize,
        profile: Option<&str>,
    ) -> Result<SessionSearchResult, ProtocolError> {
        self.prepare_auth()?;
        for attempt in 0..2 {
            let (client, rejected_access_token) = self.current_client_and_access_token();
            match search_sessions_with(
                &client,
                &self.base_url,
                &self.display_host,
                query,
                limit,
                profile,
                None,
            ) {
                Ok(result) => return Ok(result),
                Err(HttpFailure::Auth) if attempt == 0 && self.can_retry_auth() => {
                    self.reauthenticate(rejected_access_token.as_deref())?;
                }
                Err(HttpFailure::Auth) => {
                    return Err(ProtocolError::Auth(
                        "Session search was rejected (authentication missing, expired, or not allowed)."
                            .to_owned(),
                    ));
                }
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(ProtocolError::Auth(
            "Session search was rejected (authentication missing, expired, or not allowed)."
                .to_owned(),
        ))
    }

    /// Profile management REST call (`PATCH`/`DELETE /api/profiles/{name}`) with the retained
    /// cookie session and transparent in-memory re-login on a rejected cookie.
    pub fn profile_rest(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, ProtocolError> {
        self.prepare_auth()?;
        for attempt in 0..2 {
            let (client, rejected_access_token) = self.current_client_and_access_token();
            match rest_json_with(
                &client,
                &self.base_url,
                &self.display_host,
                method,
                path,
                body,
                RestAuth::None,
            ) {
                Ok(value) => return Ok(value),
                Err(HttpFailure::Auth) if attempt == 0 && self.can_retry_auth() => {
                    self.reauthenticate(rejected_access_token.as_deref())?;
                }
                Err(HttpFailure::Auth) => return Err(auth_expired()),
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(auth_expired())
    }

    /// Read a file from the gateway host as bytes for inline rendering (`/api/fs/read-data-url`).
    /// Cookies are renewed from the retained in-memory login when the gateway rejects them.
    pub fn read_media_file(
        &self,
        path: &str,
        session_id: Option<&str>,
        profile: Option<&str>,
    ) -> Result<Vec<u8>, ProtocolError> {
        self.prepare_auth()?;
        for attempt in 0..2 {
            let (client, rejected_access_token) = self.current_client_and_access_token();
            match read_data_url_with(
                &client,
                &self.base_url,
                &self.display_host,
                path,
                session_id,
                profile,
                None,
            ) {
                Ok(bytes) => return Ok(bytes),
                Err(HttpFailure::Auth) if attempt == 0 && self.can_retry_auth() => {
                    self.reauthenticate(rejected_access_token.as_deref())?;
                }
                Err(HttpFailure::Auth) => return Err(auth_expired()),
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(auth_expired())
    }

    /// Mint a fresh one-use gateway socket ticket and return the browser-compatible dial target.
    /// If the cookie was invalidated (typically by a gateway restart), signs in again with the
    /// retained in-memory login and mints a new ticket without asking the user.
    pub fn gateway_target(&self) -> Result<GatewayTarget, ProtocolError> {
        self.prepare_auth()?;
        for attempt in 0..2 {
            let (client, rejected_access_token) = self.current_client_and_access_token();
            match request_ticket(&client, &self.base_url, &self.display_host) {
                Ok(ticket) => return self.target_from_ticket(&ticket),
                Err(HttpFailure::Auth) if attempt == 0 && self.can_retry_auth() => {
                    self.reauthenticate(rejected_access_token.as_deref())?;
                }
                Err(HttpFailure::Auth) => return Err(auth_expired()),
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(auth_expired())
    }

    /// One-use `host-terminal` ticket from `POST /api/webapp/socket-ticket?socket=host-terminal`,
    /// with the same single in-memory re-sign-in as other calls. Blocking.
    pub(crate) fn host_terminal_ticket(&self) -> Result<String, ProtocolError> {
        self.prepare_auth()?;
        for attempt in 0..2 {
            let (client, rejected_access_token) = self.current_client_and_access_token();
            match request_host_terminal_ticket(&client, &self.base_url, None) {
                Ok(ticket) => return Ok(ticket),
                Err(HttpFailure::Auth) if attempt == 0 && self.can_retry_auth() => {
                    self.reauthenticate(rejected_access_token.as_deref())?;
                }
                Err(HttpFailure::Auth) => {
                    return Err(crate::host_terminal::HostTerminalError::SignIn.into());
                }
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(crate::host_terminal::HostTerminalError::SignIn.into())
    }

    fn target_from_ticket(&self, ticket: &str) -> Result<GatewayTarget, ProtocolError> {
        let mut ws_url = Url::parse(&format!("{}/api/ws", self.base_url)).map_err(|error| {
            ProtocolError::Config(format!(
                "Could not build the gateway WebSocket URL: {error}"
            ))
        })?;
        let scheme = match ws_url.scheme() {
            "https" => "wss",
            "http" => "ws",
            other => {
                return Err(ProtocolError::Config(format!(
                    "Unsupported remote URL scheme `{other}`"
                )));
            }
        };
        ws_url.set_scheme(scheme).map_err(|_| {
            ProtocolError::Config("Could not convert the gateway URL to a WebSocket URL".to_owned())
        })?;
        ws_url.query_pairs_mut().clear();
        ws_url.query_pairs_mut().append_pair("ticket", ticket);
        ws_url.set_fragment(None);

        Ok(GatewayTarget {
            url: ws_url.to_string(),
            protocols: Vec::new(),
            display_host: self.display_host.clone(),
            origin: Some(self.base_url.clone()),
            protocol: None,
            local_http: None,
            headers: self.headers_snapshot(),
        })
    }
}

fn auth_expired() -> ProtocolError {
    ProtocolError::Auth("Remote sign-in expired or was rejected. Sign in again.".to_owned())
}

fn request_ticket(
    client: &reqwest::blocking::Client,
    base_url: &str,
    display_host: &str,
) -> Result<String, HttpFailure> {
    // `/api/auth/ws-ticket` is the cookie-authenticated ticket minter used by the native Desktop's
    // remote connections. `/api/webapp/socket-ticket` is for a Webapp page and answers 404 on a
    // gateway listener surface.
    let ticket_url = format!("{base_url}/api/auth/ws-ticket");
    let response = client
        .post(&ticket_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .map_err(|error| {
            HttpFailure::Other(ProtocolError::Transport(format!(
                "Could not reach gateway {display_host} to request a socket ticket: {}",
                transport_reason(&error)
            )))
        })?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let message = error_message(response);
        return Err(match code {
            // A gated gateway answers 401, while some proxies redirect an expired cookie to /login.
            300..=399 | 401 | 403 => HttpFailure::Auth,
            // A restarting gateway/proxy can answer 429/5xx briefly; keep those retryable.
            408 | 429 | 500..=599 => HttpFailure::Other(ProtocolError::Transport(format!(
                "Gateway is not ready for a socket ticket (HTTP {code}): {message}"
            ))),
            _ => HttpFailure::Other(ProtocolError::Auth(format!(
                "Gateway refused the socket ticket (HTTP {code}): {message}"
            ))),
        });
    }
    let body: TicketBody = response.json().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Gateway returned an invalid socket ticket: {error}"
        )))
    })?;
    let ticket = body.ticket.trim();
    if ticket.is_empty() {
        return Err(HttpFailure::Other(ProtocolError::Auth(
            "Gateway returned an empty socket ticket.".to_owned(),
        )));
    }
    Ok(ticket.to_owned())
}

/// Host-terminal ticket request. Maps every refusal to a stable `HostTerminalError`; the response
/// body is never kept, so an error cannot echo a secret. A remote token is sent only as the
/// `X-Hermes-Session-Token` header.
fn request_host_terminal_ticket(
    client: &reqwest::blocking::Client,
    base_url: &str,
    session_token: Option<&str>,
) -> Result<String, HttpFailure> {
    use crate::host_terminal::{HOST_TERMINAL_SOCKET, HostTerminalError};

    let url = format!("{base_url}/api/webapp/socket-ticket?socket={HOST_TERMINAL_SOCKET}");
    let mut request = client
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(token) = session_token {
        request = request.header("X-Hermes-Session-Token", token);
    }
    let response = request
        .send()
        .map_err(|_| HttpFailure::Other(HostTerminalError::Transport.into()))?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        return Err(match code {
            // No such socket ticket path: an older gateway or a surface without host-terminal.
            404 | 405 => HttpFailure::Other(HostTerminalError::Unsupported.into()),
            300..=399 | 401 | 403 => HttpFailure::Auth,
            408 | 429 | 500..=599 => HttpFailure::Other(HostTerminalError::Retryable.into()),
            _ => HttpFailure::Other(HostTerminalError::Refused(code).into()),
        });
    }
    let body: TicketBody = response
        .json()
        .map_err(|_| HttpFailure::Other(HostTerminalError::Protocol.into()))?;
    let ticket = body.ticket.trim();
    if ticket.is_empty() {
        return Err(HttpFailure::Other(HostTerminalError::Protocol.into()));
    }
    Ok(ticket.to_owned())
}

/// Mints a host-terminal ticket for a remote gateway with an optional session token. Blocking.
pub(crate) fn mint_remote_host_terminal_ticket(
    url: &str,
    token: Option<&str>,
    headers: BTreeMap<String, String>,
) -> Result<String, ProtocolError> {
    let (_parsed, base_url, _display_host) = http_base(url)?;
    let client = http_client_with_jar_auth_headers(
        None,
        None,
        if headers.is_empty() {
            None
        } else {
            Some(&headers)
        },
    )?;
    request_host_terminal_ticket(
        &client,
        &base_url,
        token.map(str::trim).filter(|value| !value.is_empty()),
    )
    .map_err(|failure| match failure {
        HttpFailure::Auth => crate::host_terminal::HostTerminalError::SignIn.into(),
        HttpFailure::Other(error) => error,
    })
}

/// Normalise an HTTP(S) or WS(S) remote URL into the HTTP(S) base used for auth calls: no query,
/// fragment or trailing slash, path prefix preserved.
pub fn http_base(url: &str) -> Result<(Url, String, String), ProtocolError> {
    let raw = url.trim();
    if raw.is_empty() {
        return Err(ProtocolError::Config("gateway URL is empty".to_owned()));
    }
    let mut parsed = Url::parse(raw)
        .map_err(|error| ProtocolError::Config(format!("gateway URL is not valid: {error}")))?;
    let scheme = match parsed.scheme() {
        "http" | "ws" => "http",
        "https" | "wss" => "https",
        other => {
            return Err(ProtocolError::Config(format!(
                "gateway URL must be http(s) or ws(s), got `{other}`"
            )));
        }
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ProtocolError::Config(
            "gateway URL must not include a username or password".to_owned(),
        ));
    }
    parsed.set_scheme(scheme).map_err(|_| {
        ProtocolError::Config("could not convert gateway URL to HTTP(S)".to_owned())
    })?;
    parsed.set_query(None);
    parsed.set_fragment(None);
    let host = parsed
        .host_str()
        .ok_or_else(|| ProtocolError::Config("gateway URL has no host".to_owned()))?
        .to_owned();
    let display_host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    let trimmed_path = parsed.path().trim_end_matches('/').to_owned();
    parsed.set_path(if trimmed_path.is_empty() {
        "/"
    } else {
        &trimmed_path
    });
    let base_url = parsed.as_str().trim_end_matches('/').to_owned();
    Ok((parsed, base_url, display_host))
}

fn http_client() -> Result<reqwest::blocking::Client, ProtocolError> {
    http_client_with_jar(None)
}

fn http_client_with_jar(jar: Option<Arc<Jar>>) -> Result<reqwest::blocking::Client, ProtocolError> {
    http_client_with_jar_and_auth(jar, None)
}

fn http_client_with_jar_and_auth(
    jar: Option<Arc<Jar>>,
    bearer: Option<&str>,
) -> Result<reqwest::blocking::Client, ProtocolError> {
    http_client_with_jar_auth_headers(jar, bearer, None)
}

fn http_client_with_jar_auth_headers(
    jar: Option<Arc<Jar>>,
    bearer: Option<&str>,
    extra_headers: Option<&BTreeMap<String, String>>,
) -> Result<reqwest::blocking::Client, ProtocolError> {
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(format!("hermes-rune/{}", env!("CARGO_PKG_VERSION")));
    if let Some(jar) = jar {
        builder = builder.cookie_provider(jar);
    } else {
        builder = builder.cookie_store(true);
    }
    let mut default_headers = reqwest::header::HeaderMap::new();
    if let Some(token) = bearer.map(str::trim).filter(|token| !token.is_empty()) {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            ProtocolError::Auth("OAuth access token is not a valid HTTP header value.".to_owned())
        })?;
        value.set_sensitive(true);
        default_headers.insert(AUTHORIZATION, value);
    }
    if let Some(headers) = extra_headers {
        for (name, value) in headers {
            if bearer.is_some() && name.eq_ignore_ascii_case("authorization") {
                return Err(ProtocolError::Config(
                    "Authorization header is managed by the OAuth session and cannot be overridden"
                        .to_owned(),
                ));
            }
            let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| ProtocolError::Config(format!("invalid request header `{name}`")))?;
            let mut header_value = HeaderValue::from_str(value).map_err(|_| {
                ProtocolError::Config(format!("invalid value for request header `{name}`"))
            })?;
            header_value.set_sensitive(true);
            default_headers.insert(header_name, header_value);
        }
    }
    if !default_headers.is_empty() {
        builder = builder.default_headers(default_headers);
    }
    builder.build().map_err(|error| {
        ProtocolError::Transport(format!("Could not initialize the HTTP client: {error}"))
    })
}

/// Build a remote session authenticated with RFC 8252 native OAuth tokens. The access token is
/// installed as a sensitive Authorization default header and never written to disk.
pub fn oauth_session_from_tokens(
    url: &str,
    tokens: OAuthTokens,
) -> Result<RemoteSession, ProtocolError> {
    if tokens.access_token.trim().is_empty() {
        return Err(ProtocolError::Auth(
            "OAuth session is missing an access token.".to_owned(),
        ));
    }
    let (_parsed, base_url, display_host) = http_base(url)?;
    let jar = Arc::new(Jar::default());
    let client = http_client_with_jar_and_auth(Some(jar.clone()), Some(&tokens.access_token))?;
    Ok(RemoteSession {
        base_url,
        display_host,
        jar,
        client: Mutex::new(client),
        credentials: Mutex::new(SessionCredentials::OAuth(tokens)),
        headers: Mutex::new(BTreeMap::new()),
        refresh_lock: Mutex::new(()),
    })
}

/// Build a native OAuth session and attach validated connection headers to every request
/// (token refresh, REST, ticket mint and the WebSocket dial target).
pub fn oauth_session_from_tokens_with_headers(
    url: &str,
    tokens: OAuthTokens,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<RemoteSession, ProtocolError> {
    oauth_session_from_tokens(url, tokens)?.with_headers(headers)
}

/// Read one page of sessions from a remote using a deployment token (or no credential for an
/// open gateway). Uses the REST list with `X-Hermes-Session-Token`, which Hermes accepts for
/// static-token deployments.
pub fn list_remote_sessions(
    url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<PaginatedSessions, ProtocolError> {
    list_remote_sessions_for_profile(url, token, limit, offset, None)
}

/// Token/open remote variant of [`RemoteSession::list_sessions_for_profile`].
pub fn list_remote_sessions_for_profile(
    url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
    profile: Option<&str>,
) -> Result<PaginatedSessions, ProtocolError> {
    list_remote_sessions_for_profile_with_headers(
        url,
        token,
        std::iter::empty::<(String, String)>(),
        limit,
        offset,
        profile,
    )
}

/// Token/open remote session list with validated custom connection headers.
pub fn list_remote_sessions_for_profile_with_headers(
    url: &str,
    token: Option<&str>,
    headers: impl IntoIterator<Item = (String, String)>,
    limit: usize,
    offset: usize,
    profile: Option<&str>,
) -> Result<PaginatedSessions, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    let (_parsed, base_url, _host) = http_base(url)?;
    let client = http_client_with_jar_auth_headers(
        None,
        None,
        if headers.is_empty() {
            None
        } else {
            Some(&headers)
        },
    )?;
    list_sessions_with(&client, &base_url, token, limit, offset, profile).map_err(|failure| {
        match failure {
            HttpFailure::Auth => ProtocolError::Auth(
                "Remote session list was rejected (authentication missing, expired, or not allowed)."
                    .to_owned(),
            ),
            HttpFailure::Other(error) => error,
        }
    })
}

fn list_sessions_with(
    client: &reqwest::blocking::Client,
    base_url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
    profile: Option<&str>,
) -> Result<PaginatedSessions, HttpFailure> {
    let token = token.map(str::trim).filter(|token| !token.is_empty());
    list_sessions_with_header(
        client,
        base_url,
        limit,
        offset,
        profile,
        token.map(|token| ("X-Hermes-Session-Token", token)),
    )
}

fn session_list_path(limit: usize, offset: usize, profile: Option<&str>) -> String {
    let exclude = NON_CHAT_SESSION_SOURCES.join(",");
    let mut path = format!(
        "/api/sessions?limit={limit}&offset={offset}&min_messages=0&archived=exclude&order=recent&exclude_sources={exclude}"
    );
    if let Some(profile) = profile
        .map(str::trim)
        .filter(|profile| !profile.is_empty() && !profile.eq_ignore_ascii_case("default"))
    {
        path.push_str("&profile=");
        path.push_str(&encode_path_segment(profile));
    }
    path
}

fn list_sessions_with_header(
    client: &reqwest::blocking::Client,
    base_url: &str,
    limit: usize,
    offset: usize,
    profile: Option<&str>,
    auth_header: Option<(&str, &str)>,
) -> Result<PaginatedSessions, HttpFailure> {
    let url = format!("{base_url}{}", session_list_path(limit, offset, profile));
    let mut request = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(30));
    if let Some((name, value)) = auth_header {
        request = request.header(name, value);
    }
    let response = request.send().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Could not list remote sessions: {}",
            transport_reason(&error)
        )))
    })?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let message = error_message(response);
        return Err(match code {
            300..=399 | 401 | 403 => HttpFailure::Auth,
            408 | 429 | 500..=599 => HttpFailure::Other(ProtocolError::Transport(format!(
                "Remote session list is temporarily unavailable (HTTP {code}): {message}"
            ))),
            _ => HttpFailure::Other(ProtocolError::Auth(format!(
                "Remote session list failed (HTTP {code}): {message}"
            ))),
        });
    }
    response.json::<PaginatedSessions>().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Remote gateway returned an invalid session list: {error}"
        )))
    })
}

/// REST path for full-text session search; non-chat sources and the default profile are omitted
/// the same way the session list does.
fn session_search_path(query: &str, limit: usize, profile: Option<&str>) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let limit = limit.max(1);
    let mut path = format!("/api/sessions/search?q={encoded}&limit={limit}");
    if let Some(profile) = profile
        .map(str::trim)
        .filter(|profile| !profile.is_empty() && !profile.eq_ignore_ascii_case("default"))
    {
        path.push_str("&profile=");
        path.push_str(&encode_path_segment(profile));
    }
    path
}

fn search_sessions_with(
    client: &reqwest::blocking::Client,
    base_url: &str,
    display_host: &str,
    query: &str,
    limit: usize,
    profile: Option<&str>,
    auth_header: Option<(&str, &str)>,
) -> Result<SessionSearchResult, HttpFailure> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(SessionSearchResult::default());
    }
    let url = format!("{base_url}{}", session_search_path(query, limit, profile));
    let mut request = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(30));
    if let Some((name, value)) = auth_header {
        request = request.header(name, value);
    }
    let response = request.send().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Could not search sessions on {display_host}: {}",
            transport_reason(&error)
        )))
    })?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let message = error_message(response);
        return Err(match code {
            300..=399 | 401 | 403 => HttpFailure::Auth,
            404 | 405 | 501 => HttpFailure::Other(ProtocolError::Rejected(format!(
                "This gateway does not provide session search (HTTP {code}): {message}"
            ))),
            408 | 429 | 500..=599 => HttpFailure::Other(ProtocolError::Transport(format!(
                "Remote session search is temporarily unavailable (HTTP {code}): {message}"
            ))),
            _ => HttpFailure::Other(ProtocolError::Rejected(format!(
                "Remote session search failed (HTTP {code}): {message}"
            ))),
        });
    }
    response.json::<SessionSearchResult>().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Remote gateway returned an invalid session search response: {error}"
        )))
    })
}

fn map_search_failure(failure: HttpFailure) -> ProtocolError {
    match failure {
        HttpFailure::Auth => ProtocolError::Auth(
            "Session search was rejected (authentication missing, expired, or not allowed)."
                .to_owned(),
        ),
        HttpFailure::Other(error) => error,
    }
}

/// Public token/open remote session search with validated custom connection headers.
pub fn search_remote_sessions_for_profile(
    url: &str,
    token: Option<&str>,
    headers: impl IntoIterator<Item = (String, String)>,
    query: &str,
    limit: usize,
    profile: Option<&str>,
) -> Result<SessionSearchResult, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    let (_parsed, base_url, display_host) = http_base(url)?;
    let client = http_client_with_jar_auth_headers(
        None,
        None,
        if headers.is_empty() {
            None
        } else {
            Some(&headers)
        },
    )?;
    let token = token.map(str::trim).filter(|token| !token.is_empty());
    search_sessions_with(
        &client,
        &base_url,
        &display_host,
        query,
        limit,
        profile,
        token.map(|token| ("X-Hermes-Session-Token", token)),
    )
    .map_err(map_search_failure)
}

/// Convenience wrapper without a named profile or custom headers.
pub fn search_remote_sessions(
    url: &str,
    token: Option<&str>,
    query: &str,
    limit: usize,
) -> Result<SessionSearchResult, ProtocolError> {
    search_remote_sessions_for_profile(
        url,
        token,
        std::iter::empty::<(String, String)>(),
        query,
        limit,
        None,
    )
}

/// Search sessions through whichever endpoint shape the window is using (signed-in remote
/// cookie/OAuth session, token/open remote with headers, or local attach via native REST).
pub fn search_gateway_sessions(
    endpoint: &Endpoint,
    local_http: Option<&LocalGatewayAccess>,
    profile_home: Option<&str>,
    query: &str,
    limit: usize,
    profile: Option<&str>,
) -> Result<SessionSearchResult, ProtocolError> {
    match endpoint {
        Endpoint::RemoteSignIn { session } => session.search_sessions(query, limit, profile),
        Endpoint::Remote {
            url,
            token,
            headers,
        } => search_remote_sessions_for_profile(
            url,
            token.as_deref(),
            headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
            query,
            limit,
            profile,
        ),
        Endpoint::LocalAttach { .. } => {
            let Some(access) = local_http else {
                return Err(ProtocolError::Rejected(
                    "This gateway does not provide session search (local HTTP access metadata is unavailable)."
                        .to_owned(),
                ));
            };
            let path = session_search_path(query, limit, profile);
            let value = profile_rest_request(endpoint, Some(access), profile_home, "GET", &path, None)
                .map_err(|error| match error {
                    ProtocolError::Auth(message)
                        if message.starts_with("Local gateway HTTP ticket failed")
                            || message == "Local gateway rejected the profile request." =>
                    {
                        ProtocolError::Rejected(format!(
                            "This gateway does not provide session search ({message})"
                        ))
                    }
                    ProtocolError::Config(message)
                        if message.starts_with("Local gateway") =>
                    {
                        ProtocolError::Rejected(format!(
                            "This gateway does not provide session search ({message})"
                        ))
                    }
                    ProtocolError::Auth(_) => ProtocolError::Auth(
                        "Session search was rejected (authentication missing, expired, or not allowed)."
                            .to_owned(),
                    ),
                    other => other,
                })?;
            serde_json::from_value(value).map_err(|error| {
                ProtocolError::InvalidFrame(format!(
                    "Gateway returned an invalid session search response: {error}"
                ))
            })
        }
    }
}

/// Validate a locally attached gateway's HTTP origin: same-machine loopback only, no path or
/// credentials. Returns the normalized base URL without a trailing slash.
fn local_api_base(origin: &str) -> Result<String, ProtocolError> {
    let raw = origin.trim();
    let parsed = Url::parse(raw)
        .map_err(|error| ProtocolError::Config(format!("Invalid local gateway origin: {error}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ProtocolError::Config(
            "Local gateway origin must use http(s).".to_owned(),
        ));
    }
    if !matches!(parsed.host_str(), Some("127.0.0.1" | "::1")) {
        return Err(ProtocolError::Config(
            "Local gateway origin must be a loopback address.".to_owned(),
        ));
    }
    if parsed.username() != "" || parsed.password().is_some() {
        return Err(ProtocolError::Config(
            "Local gateway origin must not contain credentials.".to_owned(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ProtocolError::Config(
            "Local gateway origin must not contain a query or fragment.".to_owned(),
        ));
    }
    if !matches!(parsed.path(), "" | "/") {
        return Err(ProtocolError::Config(
            "Local gateway origin must be a bare origin.".to_owned(),
        ));
    }
    let (_, base_url, _) = http_base(raw)?;
    Ok(base_url)
}

#[cfg(unix)]
fn control_socket_error(message: &str) -> ProtocolError {
    ProtocolError::Auth(format!("Local gateway HTTP ticket failed: {message}"))
}

#[cfg(unix)]
fn private_dir(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_type().is_dir() && meta.mode() & 0o077 == 0)
}

/// A profile home may carry the operator's usual read/search mode bits (for example 0750 or
/// 0701); only write access for group/other would allow another user to swap the socket.
#[cfg(unix)]
fn safe_home_dir(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_type().is_dir() && meta.mode() & 0o022 == 0)
}

#[cfg(unix)]
fn private_node(path: &Path, want_socket: bool) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    std::fs::symlink_metadata(path).is_ok_and(|meta| {
        let kind_ok = if want_socket {
            meta.file_type().is_socket()
        } else {
            meta.file_type().is_file()
        };
        kind_ok && meta.mode() & 0o077 == 0
    })
}

#[cfg(unix)]
fn is_home_hash(value: &str) -> bool {
    value.len() == 16 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(unix)]
fn pointer_control_socket(home: &Path) -> Result<std::path::PathBuf, ProtocolError> {
    let pointer = home.join("gateway.sock.path");
    if !private_node(&pointer, false) {
        return Err(control_socket_error(
            "unsafe or missing gateway control pointer",
        ));
    }
    let text = std::fs::read_to_string(&pointer)
        .map_err(|_| control_socket_error("could not read gateway control pointer"))?;
    if text.len() > 4096 {
        return Err(control_socket_error("invalid gateway control pointer"));
    }
    let target = std::path::PathBuf::from(text.trim());
    if !target.is_absolute()
        || target.file_name().and_then(|name| name.to_str()) != Some("control.sock")
    {
        return Err(control_socket_error("invalid gateway control pointer"));
    }
    let Some(parent) = target.parent() else {
        return Err(control_socket_error("invalid gateway control pointer"));
    };
    let parent_name = parent
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let Some(hash) = parent_name.strip_prefix("hermes-gw-") else {
        return Err(control_socket_error("invalid gateway control pointer"));
    };
    if !is_home_hash(hash) || !private_dir(parent) || !private_node(&target, true) {
        return Err(control_socket_error(
            "unsafe gateway control pointer target",
        ));
    }
    Ok(target.to_path_buf())
}

#[cfg(unix)]
fn resolve_control_socket(control_home: &Path) -> Result<std::path::PathBuf, ProtocolError> {
    if !safe_home_dir(control_home) {
        return Err(control_socket_error(
            "gateway profile home is missing or group/world-writable",
        ));
    }
    let direct = control_home.join("gateway.sock");
    match std::fs::symlink_metadata(&direct) {
        Ok(meta) => {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            if meta.file_type().is_socket() && meta.mode() & 0o077 == 0 {
                return Ok(direct);
            }
            if meta.file_type().is_socket() {
                // A mount can leave an owned socket with wider mode; the private pointer is the
                // gateway's own validated fallback.
                if let Ok(path) = pointer_control_socket(control_home) {
                    return Ok(path);
                }
            }
            Err(control_socket_error("unsafe gateway control socket"))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            pointer_control_socket(control_home)
        }
        Err(_) => Err(control_socket_error("gateway control socket is missing")),
    }
}

/// One JSON line to the gateway's private control socket, one JSON line back. Unix socket only;
/// the socket's filesystem/peer permissions are the authentication boundary.
#[cfg(unix)]
fn query_local_control(
    control_home: &Path,
    request: &serde_json::Value,
) -> Result<serde_json::Value, ProtocolError> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let socket_path = resolve_control_socket(control_home)?;
    let mut stream = UnixStream::connect(&socket_path)
        .map_err(|_| control_socket_error("could not connect to gateway control socket"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| control_socket_error("could not set control socket timeout"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| control_socket_error("could not set control socket timeout"))?;
    let mut line = serde_json::to_string(request)
        .map_err(|_| control_socket_error("could not encode control request"))?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|_| control_socket_error("could not write control request"))?;
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader
        .by_ref()
        .take(65_537)
        .read_line(&mut response)
        .map_err(|_| control_socket_error("gateway control socket timed out"))?;
    if response.len() > 65_536 || !response.ends_with('\n') {
        return Err(control_socket_error("invalid gateway control response"));
    }
    serde_json::from_str(response.trim_end())
        .map_err(|_| control_socket_error("invalid gateway control response"))
}

#[cfg(not(unix))]
fn query_local_control(
    _control_home: &Path,
    _request: &serde_json::Value,
) -> Result<serde_json::Value, ProtocolError> {
    Err(ProtocolError::Config(
        "Local gateway HTTP tickets are not supported on this platform yet.".to_owned(),
    ))
}

/// Mint one single-use `native-http` ticket for the profile home `profile_home` (or the attached
/// profile when omitted), via the gateway's private control socket. This is the same same-user
/// bootstrap Hermes Desktop uses for its local REST calls; the ticket never leaves this process
/// except in the one HTTP request header it authorizes.
pub fn mint_local_native_ticket(
    access: &LocalGatewayAccess,
    profile_home: Option<&str>,
) -> Result<String, ProtocolError> {
    mint_local_ticket_for(access, profile_home, "native-http")
}

fn mint_local_ticket_for(
    access: &LocalGatewayAccess,
    profile_home: Option<&str>,
    purpose: &str,
) -> Result<String, ProtocolError> {
    let profile = profile_home
        .map(str::trim)
        .filter(|profile| !profile.is_empty())
        .unwrap_or(access.profile_id.trim());
    if profile.is_empty() || !Path::new(profile).is_absolute() {
        return Err(ProtocolError::Config(
            "Local gateway profile home is invalid.".to_owned(),
        ));
    }
    let control_home = access
        .control_home
        .as_deref()
        .map(str::trim)
        .filter(|home| !home.is_empty())
        .unwrap_or(access.profile_id.trim());
    if !Path::new(control_home).is_absolute() {
        return Err(ProtocolError::Config(
            "Local gateway control home is invalid.".to_owned(),
        ));
    }
    let request = json!({
        "protocol": 1,
        "id": 1,
        "verb": "session-ticket",
        "params": {
            "profile_id": profile,
            "instance_id": access.instance_id,
            "purpose": purpose
        }
    });
    let response = query_local_control(Path::new(control_home), &request)?;
    if response.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        let detail = response
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("gateway refused the ticket");
        return Err(ProtocolError::Auth(format!(
            "Local gateway refused the HTTP ticket: {}",
            truncate(detail, 200)
        )));
    }
    if response.get("protocol").and_then(serde_json::Value::as_u64) != Some(1)
        || response.get("id").and_then(serde_json::Value::as_u64) != Some(1)
    {
        return Err(ProtocolError::Auth(
            "Invalid local gateway ticket response.".to_owned(),
        ));
    }
    let grant = response.get("result").cloned().unwrap_or_default();
    let ticket = grant
        .get("ticket")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if ticket.is_empty()
        || grant.get("profile_id").and_then(serde_json::Value::as_str) != Some(profile)
        || grant.get("instance_id").and_then(serde_json::Value::as_str)
            != Some(access.instance_id.as_str())
        || grant
            .get("runtime_protocol")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|protocol| protocol != 1)
    {
        return Err(ProtocolError::Auth(
            "Invalid local gateway ticket response.".to_owned(),
        ));
    }
    Ok(ticket.to_owned())
}

/// Read one page of the authoritative local session list using a per-request native HTTP ticket
/// (`X-Hermes-Gateway-Ticket`). `profile_home` selects a served profile's home; `None` uses the
/// locally attached profile.
pub fn list_local_gateway_sessions(
    access: &LocalGatewayAccess,
    profile_home: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<PaginatedSessions, ProtocolError> {
    let base_url = local_api_base(&access.api_origin)?;
    let client = http_client()?;
    for attempt in 0..2 {
        let ticket = mint_local_native_ticket(access, profile_home)?;
        let result = list_sessions_with_header(
            &client,
            &base_url,
            limit,
            offset,
            None,
            Some(("X-Hermes-Gateway-Ticket", ticket.as_str())),
        );
        match result {
            Ok(page) => return Ok(page),
            Err(HttpFailure::Auth) if attempt == 0 => continue,
            Err(HttpFailure::Auth) => {
                return Err(ProtocolError::Auth(
                    "Local gateway rejected the session-list ticket. Retry connecting.".to_owned(),
                ));
            }
            Err(HttpFailure::Other(error)) => return Err(error),
        }
    }
    Err(ProtocolError::Auth(
        "Local gateway rejected the session-list ticket. Retry connecting.".to_owned(),
    ))
}

enum RestAuth<'a> {
    None,
    Token(&'a str),
    GatewayTicket(&'a str),
}

fn rest_json_with(
    client: &reqwest::blocking::Client,
    base_url: &str,
    display_host: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    auth: RestAuth<'_>,
) -> Result<serde_json::Value, HttpFailure> {
    let url = format!("{base_url}{path}");
    let method =
        reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes()).map_err(|_| {
            HttpFailure::Other(ProtocolError::Config("Invalid HTTP method.".to_owned()))
        })?;
    let mut request = client
        .request(method, url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(30));
    match auth {
        RestAuth::None => {}
        RestAuth::Token(token) => {
            request = request.header("X-Hermes-Session-Token", token);
        }
        RestAuth::GatewayTicket(ticket) => {
            request = request.header("X-Hermes-Gateway-Ticket", ticket);
        }
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Could not reach gateway {display_host}: {}",
            transport_reason(&error)
        )))
    })?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let message = error_message(response);
        return Err(match code {
            300..=399 | 401 | 403 => HttpFailure::Auth,
            408 | 429 | 500..=599 => HttpFailure::Other(ProtocolError::Transport(format!(
                "Gateway is temporarily unavailable (HTTP {code}): {message}"
            ))),
            _ => HttpFailure::Other(ProtocolError::Rejected(format!(
                "Gateway refused the request (HTTP {code}): {message}"
            ))),
        });
    }
    response.json::<serde_json::Value>().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Gateway returned an invalid JSON response: {error}"
        )))
    })
}

fn local_ticket_purpose(method: &str, path: &str) -> &'static str {
    let method = method.to_ascii_uppercase();
    let clean = path.split(['?', '#']).next().unwrap_or(path);
    if method == "POST" && clean.trim_end_matches('/') == "/api/profiles" {
        return "native-profile-create";
    }
    if matches!(method.as_str(), "PATCH" | "DELETE") && clean.starts_with("/api/profiles/") {
        return "native-profile-registry";
    }
    "native-http"
}

/// Profile-management REST call shared by remote and local attach:
/// `PATCH/DELETE /api/profiles/{name}` and friends. `profile_home` names the profile directory
/// whose local `native-profile-registry` ticket should authorize a rename/delete; defaults to the
/// attached profile.
pub fn profile_rest_request(
    endpoint: &Endpoint,
    local_http: Option<&LocalGatewayAccess>,
    profile_home: Option<&str>,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<serde_json::Value, ProtocolError> {
    let map_failure = |failure: HttpFailure| match failure {
        HttpFailure::Auth => ProtocolError::Auth(
            "Gateway rejected the profile request (authentication missing or not allowed)."
                .to_owned(),
        ),
        HttpFailure::Other(error) => error,
    };
    match endpoint {
        Endpoint::RemoteSignIn { session } => session.profile_rest(method, path, body),
        Endpoint::Remote {
            url,
            token,
            headers,
        } => {
            let (_parsed, base_url, display_host) = http_base(url)?;
            let headers =
                normalize_remote_headers(headers.iter().map(|(k, v)| (k.clone(), v.clone())))?;
            let client = http_client_with_jar_auth_headers(
                None,
                None,
                if headers.is_empty() {
                    None
                } else {
                    Some(&headers)
                },
            )?;
            let auth = match token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                Some(token) => RestAuth::Token(token),
                None => RestAuth::None,
            };
            rest_json_with(&client, &base_url, &display_host, method, path, body, auth)
                .map_err(map_failure)
        }
        Endpoint::LocalAttach { .. } => {
            let Some(access) = local_http else {
                return Err(ProtocolError::Config(
                    "Local gateway HTTP access metadata is unavailable.".to_owned(),
                ));
            };
            let base_url = local_api_base(&access.api_origin)?;
            let home = profile_home
                .map(str::trim)
                .filter(|home| !home.is_empty())
                .unwrap_or(access.profile_id.as_str());
            let purpose = local_ticket_purpose(method, path);
            let client = http_client()?;
            for attempt in 0..2 {
                let ticket = mint_local_ticket_for(access, Some(home), purpose)?;
                match rest_json_with(
                    &client,
                    &base_url,
                    &base_url,
                    method,
                    path,
                    body,
                    RestAuth::GatewayTicket(&ticket),
                ) {
                    Ok(value) => return Ok(value),
                    Err(HttpFailure::Auth) if attempt == 0 => continue,
                    Err(failure) => return Err(map_failure(failure)),
                }
            }
            Err(ProtocolError::Auth(
                "Local gateway rejected the profile request.".to_owned(),
            ))
        }
    }
}

/// Percent-encode one URL path segment (profile ids are usually already ASCII-safe).
pub fn encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(*byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Ask a remote gateway whether it requires auth and which interactive providers it offers.
/// Read-only: sends no credentials.
pub fn probe_remote_auth(url: &str) -> Result<RemoteAuthInfo, ProtocolError> {
    probe_remote_auth_with_headers(url, std::iter::empty::<(String, String)>())
}

/// Like [`probe_remote_auth`], sending validated custom headers (for example Cloudflare Access
/// gates that answer every unauthenticated request with 403).
pub fn probe_remote_auth_with_headers(
    url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<RemoteAuthInfo, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    let (_parsed, base_url, display_host) = http_base(url)?;
    let client = http_client_with_jar_auth_headers(
        None,
        None,
        if headers.is_empty() {
            None
        } else {
            Some(&headers)
        },
    )?;

    let status_url = format!("{base_url}/api/status");
    let response = client
        .get(&status_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach remote gateway {base_url}: {}",
                transport_reason(&error)
            ))
        })?;
    let status_code = response.status();
    if !status_code.is_success() {
        let message = error_message(response);
        return Err(
            if status_code.as_u16() >= 500 || status_code.as_u16() == 429 {
                ProtocolError::Transport(format!(
                    "Remote gateway status check failed (HTTP {}): {message}",
                    status_code.as_u16()
                ))
            } else {
                ProtocolError::Auth(format!(
                    "Remote gateway status check failed (HTTP {}): {message}",
                    status_code.as_u16()
                ))
            },
        );
    }
    let status: StatusBody = response.json().map_err(|error| {
        ProtocolError::Transport(format!(
            "Remote gateway returned an invalid status response: {error}"
        ))
    })?;
    if !status.auth_required {
        return Ok(RemoteAuthInfo {
            base_url,
            display_host,
            auth_required: false,
            auth_flows: status.auth_flows,
            providers: Vec::new(),
        });
    }

    let providers_url = format!("{base_url}/api/auth/providers");
    let response = client
        .get(&providers_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Remote gateway requires sign-in, but its provider list is unreachable: {}",
                transport_reason(&error)
            ))
        })?;
    let code = response.status();
    if !code.is_success() {
        let message = error_message(response);
        return Err(if code.as_u16() >= 500 || code.as_u16() == 429 {
            ProtocolError::Transport(format!(
                "Remote gateway requires sign-in, but its provider list is unavailable (HTTP {}): {message}",
                code.as_u16()
            ))
        } else {
            ProtocolError::Auth(format!(
                "Remote gateway requires sign-in, but did not advertise an interactive provider (HTTP {}): {message}",
                code.as_u16()
            ))
        });
    }
    let body: ProvidersBody = response.json().map_err(|error| {
        ProtocolError::Transport(format!(
            "Remote gateway returned an invalid provider list: {error}"
        ))
    })?;
    Ok(RemoteAuthInfo {
        base_url,
        display_host,
        auth_required: true,
        auth_flows: status.auth_flows,
        providers: body.providers,
    })
}

/// Sign in to `url` by choosing a password-capable provider advertised by the gateway.
pub fn sign_in_remote(
    url: &str,
    username: &str,
    password: &str,
) -> Result<RemoteSession, ProtocolError> {
    let info = probe_remote_auth(url)?;
    if !info.auth_required {
        return Err(ProtocolError::Auth(
            "This gateway does not require sign-in; connect without credentials.".to_owned(),
        ));
    }
    let Some(provider) = info.password_provider().cloned() else {
        return Err(ProtocolError::Auth(format!(
            "This gateway only offers browser sign-in ({}). The Rune spike supports username and password sign-in here; configure a session token or use the Hermes Desktop browser sign-in.",
            info.provider_names()
        )));
    };
    sign_in_remote_with_provider(url, &provider.name, username, password)
}

/// Sign in with an explicit provider name (e.g. `basic`), without re-probing the status endpoint.
/// The returned session retains the login in memory for transparent re-authentication.
pub fn sign_in_remote_with_provider(
    url: &str,
    provider: &str,
    username: &str,
    password: &str,
) -> Result<RemoteSession, ProtocolError> {
    sign_in_remote_with_provider_with_headers(
        url,
        provider,
        username,
        password,
        std::iter::empty::<(String, String)>(),
    )
}

/// Password sign-in sending validated gateway connection headers on the login request and every
/// later request (including transparent re-authentication and ticket minting).
pub fn sign_in_remote_with_provider_with_headers(
    url: &str,
    provider: &str,
    username: &str,
    password: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<RemoteSession, ProtocolError> {
    if username.trim().is_empty() || password.is_empty() {
        return Err(ProtocolError::Auth(
            "Enter both username and password.".to_owned(),
        ));
    }
    let headers = normalize_remote_headers(headers)?;
    let (_parsed, base_url, display_host) = http_base(url)?;
    let jar = Arc::new(Jar::default());
    let client = http_client_with_jar_auth_headers(
        Some(jar.clone()),
        None,
        if headers.is_empty() {
            None
        } else {
            Some(&headers)
        },
    )?;
    password_login_with_client(
        &client,
        &base_url,
        &display_host,
        provider,
        username,
        password,
    )?;

    Ok(RemoteSession {
        base_url,
        display_host,
        jar,
        client: Mutex::new(client),
        credentials: Mutex::new(SessionCredentials::Password(StoredLogin {
            provider: provider.to_owned(),
            username: username.trim().to_owned(),
            password: password.to_owned(),
        })),
        headers: Mutex::new(headers),
        refresh_lock: Mutex::new(()),
    })
}

/// Best-effort import of an existing **Hermes Desktop** sign-in for `url`.
///
/// On Linux, the desktop app's "Sign in" flow leaves its gateway session cookies
/// (`hermes_session_at`, `hermes_session_rt`, `hermes_session_provider`) in Chromium's cookie database
/// for the `hermes-remote-oauth` partition. When they are readable (unencrypted `value` cells, as on
/// this machine), we copy only those Hermes-named cookies for the target host into a fresh reqwest
/// cookie jar. No unrelated browser cookies are read. If the DB is absent, locked, encrypted, or
/// holds no usable session, this returns `None` and the caller falls back to the sign-in card.
///
/// The imported session has no retained password, so it can reconnect through cookie refreshes
/// and fresh tickets but, if the gateway invalidates the session by restarting, it returns to the
/// sign-in card rather than re-authenticating silently.
pub fn import_hermes_session(url: &str) -> Option<RemoteSession> {
    import_hermes_session_with_headers(url, std::iter::empty::<(String, String)>())
}

/// Like [`import_hermes_session`], attaching validated gateway connection headers to the
/// imported session so ticket minting and REST calls pass header-gated proxies.
pub fn import_hermes_session_with_headers(
    url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Option<RemoteSession> {
    let headers = normalize_remote_headers(headers).ok()?;
    let (parsed, base_url, display_host) = http_base(url).ok()?;
    let host = parsed.host_str()?.to_owned();
    for candidate in hermes_cookie_db_candidates() {
        if let Some(session) = import_session_from_cookie_db_parts(
            &candidate,
            &parsed,
            &base_url,
            &display_host,
            &host,
            &headers,
        ) {
            return Some(session);
        }
    }
    None
}

/// Import an existing Hermes Desktop session from an explicit Chromium cookie DB path. Used by
/// tests and by `HERMES_RUNE_HERMES_COOKIE_DB` overrides.
pub fn import_session_from_cookie_db(db_path: &Path, url: &str) -> Option<RemoteSession> {
    import_session_from_cookie_db_with_headers(db_path, url, std::iter::empty::<(String, String)>())
}

/// Import a Hermes Desktop session from an explicit cookie DB and attach validated connection
/// headers to it.
pub fn import_session_from_cookie_db_with_headers(
    db_path: &Path,
    url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Option<RemoteSession> {
    let headers = normalize_remote_headers(headers).ok()?;
    let (parsed, base_url, display_host) = http_base(url).ok()?;
    let host = parsed.host_str()?.to_owned();
    import_session_from_cookie_db_parts(db_path, &parsed, &base_url, &display_host, &host, &headers)
}

fn import_session_from_cookie_db_parts(
    db_path: &Path,
    parsed_url: &Url,
    base_url: &str,
    display_host: &str,
    host: &str,
    headers: &BTreeMap<String, String>,
) -> Option<RemoteSession> {
    if !db_path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(250));
    let dotted = format!(".{host}");
    let mut stmt = conn
        .prepare(
            "SELECT name, value FROM cookies \
             WHERE (host_key = ?1 OR host_key = ?2) \
               AND value IS NOT NULL AND value <> '' \
               AND (name LIKE '%hermes_session_at%' \
                 OR name LIKE '%hermes_session_rt%' \
                 OR name LIKE '%hermes_session_provider%')",
        )
        .ok()?;
    let rows = stmt
        .query_map(params![host, dotted], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .ok()?;
    let mut cookies: Vec<(String, String)> = rows.flatten().collect();
    if cookies.is_empty() {
        return None;
    }
    cookies.sort();
    cookies.dedup();
    if !cookies
        .iter()
        .any(|(name, _)| name.contains("hermes_session_at") || name.contains("hermes_session_rt"))
    {
        return None;
    }

    // A fresh jar for this imported session; later Set-Cookie refreshes rotate into it.
    let jar = Arc::new(Jar::default());
    for (name, value) in &cookies {
        // Values are opaque tokens, not header-shaped text; reject line breaks defensively.
        if value.contains('\r')
            || value.contains('\n')
            || name.contains('\r')
            || name.contains('\n')
        {
            continue;
        }
        jar.add_cookie_str(&format!("{name}={value}; Path=/"), parsed_url);
    }
    let client = http_client_with_jar_auth_headers(
        Some(jar.clone()),
        None,
        if headers.is_empty() {
            None
        } else {
            Some(headers)
        },
    )
    .ok()?;
    Some(RemoteSession {
        base_url: base_url.to_owned(),
        display_host: display_host.to_owned(),
        jar,
        client: Mutex::new(client),
        credentials: Mutex::new(SessionCredentials::ImportedCookies),
        headers: Mutex::new(headers.clone()),
        refresh_lock: Mutex::new(()),
    })
}

fn hermes_cookie_db_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("HERMES_RUNE_HERMES_COOKIE_DB") {
        let explicit = explicit.trim();
        if !explicit.is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        for relative in [
            ".config/Hermes/Partitions/hermes-remote-oauth/Cookies",
            ".config/hermes/Partitions/hermes-remote-oauth/Cookies",
            "Library/Application Support/Hermes/Partitions/hermes-remote-oauth/Cookies",
        ] {
            candidates.push(home.join(relative));
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        for product in ["Hermes", "hermes"] {
            candidates.push(
                PathBuf::from(&appdata)
                    .join(product)
                    .join("Partitions/hermes-remote-oauth/Cookies"),
            );
        }
    }
    candidates
}

fn password_login_with_client(
    client: &reqwest::blocking::Client,
    base_url: &str,
    display_host: &str,
    provider: &str,
    username: &str,
    password: &str,
) -> Result<(), ProtocolError> {
    let login_url = format!("{base_url}/auth/password-login");
    let response = client
        .post(&login_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&json!({
            "provider": provider,
            "username": username.trim(),
            "password": password,
            "next": "",
        }))
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach the sign-in endpoint on {display_host}: {}",
                transport_reason(&error)
            ))
        })?;
    let code = response.status();
    if !code.is_success() {
        let status = code.as_u16();
        let message = error_message(response);
        let (friendly, retryable) = match status {
            401 => ("Invalid username or password.".to_owned(), false),
            404 => (
                "This gateway no longer offers that sign-in method. Reopen the sign-in screen and try again."
                    .to_owned(),
                false,
            ),
            // A restarting gateway may briefly rate-limit or answer from a proxy; keep retrying.
            429 => (
                format!("Too many sign-in attempts: {message}"),
                true,
            ),
            502..=504 => (
                format!("The gateway's sign-in service is temporarily unavailable (HTTP {status}): {message}"),
                true,
            ),
            403 => (format!("The gateway refused the sign-in request: {message}"), false),
            _ => (format!("Sign-in failed (HTTP {status}): {message}"), false),
        };
        return Err(if retryable {
            ProtocolError::Transport(friendly)
        } else {
            ProtocolError::Auth(friendly)
        });
    }
    Ok(())
}

/// Fetch one media file for the active endpoint. Remote gateways serve it through the same
/// authenticated `/api/fs/read-data-url` route Hermes Desktop uses; a local attach reads the
/// local filesystem directly. Data is returned as raw bytes, never logged.
pub fn read_gateway_media(
    endpoint: &Endpoint,
    path: &str,
    session_id: Option<&str>,
) -> Result<Vec<u8>, ProtocolError> {
    read_gateway_media_for(endpoint, path, session_id, None)
}

/// Fetch one media file with an explicit active profile (remote gateways scope FS reads by it).
pub fn read_gateway_media_for(
    endpoint: &Endpoint,
    path: &str,
    session_id: Option<&str>,
    profile: Option<&str>,
) -> Result<Vec<u8>, ProtocolError> {
    let path = path.trim();
    if path.is_empty() {
        return Err(ProtocolError::Config("Media path is empty.".to_owned()));
    }
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return fetch_external_media(path);
    }
    match endpoint {
        Endpoint::LocalAttach { .. } => read_local_media_file(path),
        Endpoint::RemoteSignIn { session } => session.read_media_file(path, session_id, profile),
        Endpoint::Remote {
            url,
            token,
            headers,
        } => {
            let (_parsed, base_url, display_host) = http_base(url)?;
            let headers =
                normalize_remote_headers(headers.iter().map(|(k, v)| (k.clone(), v.clone())))?;
            let client = http_client_with_jar_auth_headers(
                None,
                None,
                if headers.is_empty() {
                    None
                } else {
                    Some(&headers)
                },
            )?;
            read_data_url_with(
                &client,
                &base_url,
                &display_host,
                path,
                session_id,
                profile,
                token.as_deref(),
            )
            .map_err(|failure| match failure {
                HttpFailure::Auth => ProtocolError::Auth(
                    "Gateway rejected the media request (authentication missing or not allowed)."
                        .to_owned(),
                ),
                HttpFailure::Other(error) => error,
            })
        }
    }
}

/// Fetch an external HTTP(S) image referenced by Markdown `![alt](url)` syntax.
/// Public URLs only; response size is capped at [`MAX_MEDIA_BYTES`].
pub fn fetch_external_media(raw_url: &str) -> Result<Vec<u8>, ProtocolError> {
    let raw_url = raw_url.trim();
    let url = Url::parse(raw_url)
        .map_err(|error| ProtocolError::Config(format!("Invalid image URL: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ProtocolError::Config(
            "Only http and https image URLs are supported.".to_owned(),
        ));
    }
    let host = url.host_str().unwrap_or("remote host").to_owned();
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .timeout(Duration::from_secs(30))
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(format!("hermes-rune/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| {
            ProtocolError::Transport(format!("Could not initialize the image client: {error}"))
        })?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "image/*,*/*;q=0.8")
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach {host} to load image: {}",
                transport_reason(&error)
            ))
        })?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let reason = status.canonical_reason().unwrap_or("request failed");
        return Err(ProtocolError::Rejected(format!(
            "Could not load image from {host} (HTTP {code}): {reason}"
        )));
    }
    if let Some(length) = response.content_length()
        && length > MAX_MEDIA_BYTES as u64
    {
        return Err(ProtocolError::Config(format!(
            "Image is too large (limit {} MB).",
            MAX_MEDIA_BYTES / (1024 * 1024)
        )));
    }
    let mut body = Vec::new();
    response
        .take(MAX_MEDIA_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not read image response from {host}: {}",
                truncate(&error.to_string(), 200)
            ))
        })?;
    if body.len() > MAX_MEDIA_BYTES {
        return Err(ProtocolError::Config(format!(
            "Image is too large (limit {} MB).",
            MAX_MEDIA_BYTES / (1024 * 1024)
        )));
    }
    if body.is_empty() {
        return Err(ProtocolError::Config(format!(
            "Image response from {host} was empty."
        )));
    }
    Ok(body)
}

fn read_local_media_file(path: &str) -> Result<Vec<u8>, ProtocolError> {
    let expanded = if let Some(rest) = path.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest))
            .unwrap_or_else(|| PathBuf::from(path))
    } else if let Some(rest) = path.strip_prefix("file://") {
        PathBuf::from(rest)
    } else {
        PathBuf::from(path)
    };
    let metadata = std::fs::metadata(&expanded).map_err(|error| {
        ProtocolError::Config(format!(
            "Could not read media file {}: {error}",
            expanded
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| expanded.display().to_string())
        ))
    })?;
    if !metadata.is_file() {
        return Err(ProtocolError::Config(
            "Media path is not a file.".to_owned(),
        ));
    }
    if metadata.len() > MAX_MEDIA_BYTES as u64 {
        return Err(ProtocolError::Config(format!(
            "Media file is too large (limit {} MB).",
            MAX_MEDIA_BYTES / (1024 * 1024)
        )));
    }
    std::fs::read(&expanded)
        .map_err(|error| ProtocolError::Config(format!("Could not read media file: {error}")))
}

fn read_data_url_with(
    client: &reqwest::blocking::Client,
    base_url: &str,
    display_host: &str,
    path: &str,
    session_id: Option<&str>,
    profile: Option<&str>,
    token: Option<&str>,
) -> Result<Vec<u8>, HttpFailure> {
    let mut url = Url::parse(&format!("{base_url}/api/fs/read-data-url")).map_err(|error| {
        HttpFailure::Other(ProtocolError::Config(format!(
            "Could not build media URL: {error}"
        )))
    })?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("path", path);
        if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
            query.append_pair("session_id", session_id);
        }
        if let Some(profile) = profile.map(str::trim).filter(|profile| !profile.is_empty()) {
            query.append_pair("profile", profile);
        }
    }
    let mut request = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(30));
    if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
        request = request.header("X-Hermes-Session-Token", token);
    }
    let response = request.send().map_err(|error| {
        HttpFailure::Other(ProtocolError::Transport(format!(
            "Could not reach gateway {display_host} to load media: {}",
            transport_reason(&error)
        )))
    })?;
    let status = response.status();
    if !status.is_success() {
        let code = status.as_u16();
        let message = error_message(response);
        return Err(match code {
            300..=399 | 401 | 403 => HttpFailure::Auth,
            408 | 429 | 500..=599 => HttpFailure::Other(ProtocolError::Transport(format!(
                "Gateway media endpoint is temporarily unavailable (HTTP {code}): {message}"
            ))),
            _ => HttpFailure::Other(ProtocolError::Rejected(format!(
                "Could not load media (HTTP {code}): {message}"
            ))),
        });
    }
    let mut body = Vec::new();
    response
        .take(MAX_MEDIA_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|error| {
            HttpFailure::Other(ProtocolError::Transport(format!(
                "Could not read media response: {}",
                truncate(&error.to_string(), 200)
            )))
        })?;
    if body.len() > MAX_MEDIA_BYTES {
        return Err(HttpFailure::Other(ProtocolError::Config(format!(
            "Media file is too large (limit {} MB).",
            MAX_MEDIA_BYTES / (1024 * 1024)
        ))));
    }
    let text = String::from_utf8(body).map_err(|_| {
        HttpFailure::Other(ProtocolError::InvalidFrame(
            "Media endpoint returned non-UTF-8 data.".to_owned(),
        ))
    })?;
    let text = text.trim();
    let data_url = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::String(value)) => value,
        Ok(value) => value
            .get("data_url")
            .or_else(|| value.get("dataUrl"))
            .and_then(|field| field.as_str())
            .unwrap_or(text)
            .to_owned(),
        Err(_) => text.to_owned(),
    };
    decode_data_url(&data_url).map_err(HttpFailure::Other)
}

/// Encode bytes as standard padded base64 for `image.attach_bytes` / `file.attach` payloads.
pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 63) as usize] as char);
        out.push(TABLE[((triple >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Build a base64 data URL for a file attachment upload.
pub fn base64_data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", encode_base64(bytes))
}

/// Decode a `data:<mime>;base64,...` URL (or raw base64 payload) into bytes.
pub fn decode_data_url(data_url: &str) -> Result<Vec<u8>, ProtocolError> {
    let trimmed = data_url.trim();
    if let Some(rest) = trimmed.strip_prefix("data:") {
        let (meta, payload) = rest.split_once(',').ok_or_else(|| {
            ProtocolError::InvalidFrame("Media data URL has no payload.".to_owned())
        })?;
        if meta
            .split(';')
            .any(|part| part.eq_ignore_ascii_case("base64"))
        {
            decode_base64(payload)
        } else {
            decode_percent(payload)
        }
    } else {
        decode_base64(trimmed)
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, ProtocolError> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() || byte == b'=' {
            continue;
        }
        let Some(val) = value(byte) else {
            return Err(ProtocolError::InvalidFrame(
                "Media payload is not valid base64.".to_owned(),
            ));
        };
        buffer = (buffer << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    if out.len() > MAX_MEDIA_BYTES {
        return Err(ProtocolError::Config(format!(
            "Media file is too large (limit {} MB).",
            MAX_MEDIA_BYTES / (1024 * 1024)
        )));
    }
    Ok(out)
}

fn decode_percent(input: &str) -> Result<Vec<u8>, ProtocolError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            let value = u8::from_str_radix(hex, 16).map_err(|_| {
                ProtocolError::InvalidFrame(
                    "Media data URL has invalid percent encoding.".to_owned(),
                )
            })?;
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    Ok(out)
}

fn error_message(response: reqwest::blocking::Response) -> String {
    let status = response.status();
    let fallback = status
        .canonical_reason()
        .unwrap_or("request failed")
        .to_owned();
    let text = response.text().unwrap_or_default();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return fallback;
    }
    // Hermes errors are JSON (`detail` / `error`); plain proxies may return HTML. Keep the result
    // short and never echo large pages into the UI.
    let message = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .and_then(|value| {
            value
                .get("detail")
                .or_else(|| value.get("error"))
                .and_then(|field| field.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| trimmed.lines().next().unwrap_or("").to_owned());
    truncate(&message, 240).to_owned()
}

fn transport_reason(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "timed out".to_owned()
    } else if error.is_connect() {
        "connection failed".to_owned()
    } else {
        truncate(&error.to_string(), 200).to_owned()
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls_decode_base64_and_percent_payloads() {
        assert_eq!(
            decode_data_url("data:image/png;base64,UE5H").expect("base64 data URL"),
            b"PNG"
        );
        assert_eq!(
            decode_data_url("data:text/plain,a%20b%2Fc").expect("percent data URL"),
            b"a b/c"
        );
        // Raw base64 is accepted as a fallback for plain-string API answers.
        assert_eq!(decode_data_url("UE5H").expect("raw base64"), b"PNG");
        assert!(decode_data_url("data:image/png;base64,***").is_err());
        assert!(decode_data_url("data:image/png").is_err());
        for sample in [b"".as_slice(), b"P", b"PN", b"PNG", b"hello world"] {
            let encoded = encode_base64(sample);
            assert_eq!(decode_data_url(&encoded).unwrap(), sample);
            assert!(
                base64_data_url("application/octet-stream", sample)
                    .starts_with("data:application/octet-stream;base64,")
            );
        }
    }

    #[test]
    fn session_list_path_excludes_non_chat_sources_and_scopes_named_profiles() {
        assert_eq!(
            session_list_path(40, 80, None),
            "/api/sessions?limit=40&offset=80&min_messages=0&archived=exclude&order=recent&exclude_sources=acp,cron,kanban,oneshot,subagent,tool"
        );
        assert_eq!(
            session_list_path(40, 0, Some("default")),
            session_list_path(40, 0, None)
        );
        assert_eq!(
            session_list_path(40, 0, Some("programmer")),
            "/api/sessions?limit=40&offset=0&min_messages=0&archived=exclude&order=recent&exclude_sources=acp,cron,kanban,oneshot,subagent,tool&profile=programmer"
        );
        assert!(session_list_path(5, 0, Some("a/b c")).ends_with("&profile=a%2Fb%20c"));
    }

    #[test]
    fn local_profile_rest_tickets_use_the_profile_management_purposes() {
        assert_eq!(
            local_ticket_purpose("POST", "/api/profiles"),
            "native-profile-create"
        );
        assert_eq!(
            local_ticket_purpose("POST", "/api/profiles/"),
            "native-profile-create"
        );
        assert_eq!(
            local_ticket_purpose("PATCH", "/api/profiles/research"),
            "native-profile-registry"
        );
        assert_eq!(
            local_ticket_purpose("DELETE", "/api/profiles/research?force=1"),
            "native-profile-registry"
        );
        assert_eq!(local_ticket_purpose("GET", "/api/profiles"), "native-http");
        assert_eq!(
            local_ticket_purpose("GET", "/api/profiles/research/soul"),
            "native-http"
        );
        assert_eq!(encode_path_segment("scout_2"), "scout_2");
        assert_eq!(encode_path_segment("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn local_media_fetch_reads_files_and_reports_missing_or_oversized() {
        let dir = std::env::temp_dir().join(format!(
            "hermes-rune-media-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("picture.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n").expect("fixture file");
        let endpoint = Endpoint::LocalAttach { hermes_bin: None };
        let bytes = read_gateway_media(&endpoint, file.to_str().unwrap(), None).expect("read");
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\n");

        let missing = dir.join("missing.png");
        let error = read_gateway_media(&endpoint, missing.to_str().unwrap(), None)
            .expect_err("missing file refused");
        assert!(!error.to_string().contains('\n'));

        let big = dir.join("big.png");
        let handle = std::fs::File::create(&big).expect("big file");
        handle
            .set_len(MAX_MEDIA_BYTES as u64 + 1)
            .expect("sparse file length");
        let error = read_gateway_media(&endpoint, big.to_str().unwrap(), None)
            .expect_err("oversized file refused");
        assert!(error.to_string().contains("too large"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_media_fetch_rejects_other_schemes() {
        let error = fetch_external_media("file:///etc/passwd").expect_err("file scheme refused");
        assert!(error.to_string().contains("http"));
        let error = fetch_external_media("not a url").expect_err("invalid URL refused");
        assert!(error.to_string().contains("Invalid image URL"));
    }

    #[test]
    fn auth_providers_accept_string_and_oauth_objects_with_camel_or_snake_fields() {
        let body: ProvidersBody = serde_json::from_str(
            r#"{"providers":[
                "basic",
                "nous",
                {"name":"oidc","displayName":"Company SSO","supportsPassword":false,"supportsOAuth":true,"loginUrl":"https://gateway/auth/native/authorize","description":"SSO"},
                {"name":"custom","supports_password":true},
                "",
                {"display_name":"No name"}
            ]}"#,
        )
        .expect("providers parse leniently");
        assert_eq!(
            body.providers.len(),
            4,
            "blank/malformed entries are skipped"
        );
        let basic = &body.providers[0];
        assert_eq!(basic.name, "basic");
        assert!(basic.supports_password);
        assert!(!basic.uses_oauth());
        let nous = &body.providers[1];
        assert_eq!(nous.name, "nous");
        assert!(!nous.supports_password);
        assert!(nous.uses_oauth());
        let oidc = &body.providers[2];
        assert_eq!(oidc.label(), "Company SSO");
        assert!(oidc.supports_oauth);
        assert!(oidc.uses_oauth());
        assert_eq!(
            oidc.login_url.as_deref(),
            Some("https://gateway/auth/native/authorize")
        );
        let custom = &body.providers[3];
        assert!(custom.supports_password);
        assert!(
            !custom.supports_oauth,
            "explicit password provider is not OAuth"
        );
    }

    #[test]
    fn remote_auth_info_exposes_native_oauth_flow_and_provider_choice() {
        let info = RemoteAuthInfo {
            base_url: "https://gateway.example/hermes".to_owned(),
            display_host: "gateway.example".to_owned(),
            auth_required: true,
            auth_flows: vec!["native_pkce".to_owned()],
            providers: vec![
                AuthProvider {
                    name: "nous".to_owned(),
                    display_name: "Nous Portal".to_owned(),
                    supports_password: false,
                    supports_oauth: true,
                    login_url: None,
                    description: String::new(),
                },
                AuthProvider {
                    name: "basic".to_owned(),
                    display_name: "Password".to_owned(),
                    supports_password: true,
                    supports_oauth: false,
                    login_url: None,
                    description: String::new(),
                },
            ],
        };
        assert!(info.supports_native_oauth());
        assert!(info.supports_interactive_sign_in());
        assert_eq!(info.oauth_provider().map(|p| p.name.as_str()), Some("nous"));
        assert_eq!(
            info.password_provider().map(|p| p.name.as_str()),
            Some("basic")
        );
        assert_eq!(info.provider_names(), "Nous Portal, Password");

        let plain = RemoteAuthInfo {
            auth_flows: vec!["password".to_owned()],
            providers: Vec::new(),
            ..info
        };
        assert!(!plain.supports_native_oauth());
        assert!(!plain.supports_interactive_sign_in());
    }

    #[test]
    fn credential_debug_output_redacts_tokens_and_passwords() {
        let login = SessionCredentials::Password(StoredLogin {
            provider: "basic".to_owned(),
            username: "alice".to_owned(),
            password: "hunter2-secret".to_owned(),
        });
        let debug = format!("{login:?}");
        assert!(debug.contains("Password"));
        assert!(debug.contains("alice"));
        assert!(!debug.contains("hunter2-secret"));

        let tokens = OAuthTokens {
            access_token: "access-secret".to_owned(),
            refresh_token: "refresh-secret".to_owned(),
            expires_at: 1234.5,
            provider: "nous".to_owned(),
            user_id: "user-1".to_owned(),
            login_id: "login-1".to_owned(),
        };
        let oauth = SessionCredentials::OAuth(tokens.clone());
        let debug = format!("{oauth:?}");
        assert!(debug.contains("OAuth"));
        assert!(debug.contains("nous"));
        assert!(!debug.contains("access-secret"));
        assert!(!debug.contains("refresh-secret"));
        let debug = format!("{tokens:?}");
        assert!(!debug.contains("access-secret"));
        assert!(!debug.contains("refresh-secret"));
        assert!(debug.contains("1234.5"));
    }

    #[test]
    fn session_search_path_encodes_query_and_optional_profile() {
        assert_eq!(
            session_search_path("rollback notes & more", 20, None),
            "/api/sessions/search?q=rollback+notes+%26+more&limit=20"
        );
        assert_eq!(
            session_search_path("fiszki", 0, Some("default")),
            "/api/sessions/search?q=fiszki&limit=1"
        );
        assert_eq!(
            session_search_path("fiszki", 10, Some("worker/1")),
            "/api/sessions/search?q=fiszki&limit=10&profile=worker%2F1"
        );
    }
}
