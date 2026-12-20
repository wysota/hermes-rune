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

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::cookie::Jar;
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::attach::GatewayTarget;
use crate::error::ProtocolError;
use crate::model::PaginatedSessions;

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Deserialize)]
pub struct AuthProvider {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub supports_password: bool,
}

impl AuthProvider {
    pub fn label(&self) -> &str {
        if self.display_name.trim().is_empty() {
            &self.name
        } else {
            &self.display_name
        }
    }
}

/// Result of probing a remote gateway before attempting to dial its WebSocket.
#[derive(Debug, Clone)]
pub struct RemoteAuthInfo {
    /// Normalised HTTP(S) base, including any reverse-proxy prefix, without a trailing slash.
    pub base_url: String,
    pub display_host: String,
    pub auth_required: bool,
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
}

#[derive(Deserialize)]
struct ProvidersBody {
    #[serde(default)]
    providers: Vec<AuthProvider>,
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

/// A signed-in remote gateway: cookie-jar HTTP client plus in-memory login for transparent
/// re-authentication. Every dial mints a fresh one-use WebSocket ticket.
pub struct RemoteSession {
    base_url: String,
    display_host: String,
    client: Mutex<reqwest::blocking::Client>,
    login: Option<StoredLogin>,
}

impl fmt::Debug for RemoteSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteSession")
            .field("base_url", &self.base_url)
            .field("display_host", &self.display_host)
            .field("client", &"<cookie session>")
            .field("login", &self.login)
            .finish()
    }
}

/// Internal HTTP failure classification: only `Auth` is allowed to trigger a re-login or reset
/// the UI back to the sign-in card. Network errors and 5xx/429 answers stay retryable `Other`.
enum HttpFailure {
    Auth,
    Other(ProtocolError),
}

impl RemoteSession {
    /// Normalised HTTP(S) base URL (prefix included, no trailing slash).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn display_host(&self) -> &str {
        &self.display_host
    }

    fn current_client(&self) -> reqwest::blocking::Client {
        self.client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn install_client(&self, client: reqwest::blocking::Client) {
        *self
            .client
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = client;
    }

    /// Sign in again with the in-memory login and replace the cookie jar. Returns `Auth` only when
    /// the gateway actually rejects the credentials; transport/5xx failures stay retryable.
    fn reauthenticate(&self) -> Result<(), ProtocolError> {
        let Some(login) = &self.login else {
            return Err(ProtocolError::Auth(
                "Remote sign-in expired or was rejected. Sign in again.".to_owned(),
            ));
        };
        let client = http_client()?;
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

    /// Read one page of the authoritative session list. A cookie rejected by a restarted gateway
    /// is renewed once from the in-memory login before giving up.
    pub fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<PaginatedSessions, ProtocolError> {
        for attempt in 0..2 {
            let client = self.current_client();
            match list_sessions_with(&client, &self.base_url, None, limit, offset) {
                Ok(page) => return Ok(page),
                Err(HttpFailure::Auth) if attempt == 0 && self.login.is_some() => {
                    self.reauthenticate()?;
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
        for attempt in 0..2 {
            let client = self.current_client();
            match request_ticket(&client, &self.base_url, &self.display_host) {
                Ok(ticket) => return self.target_from_ticket(&ticket),
                Err(HttpFailure::Auth) if attempt == 0 && self.login.is_some() => {
                    self.reauthenticate()?;
                }
                Err(HttpFailure::Auth) => return Err(auth_expired()),
                Err(HttpFailure::Other(error)) => return Err(error),
            }
        }
        Err(auth_expired())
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
    builder.build().map_err(|error| {
        ProtocolError::Transport(format!("Could not initialize the HTTP client: {error}"))
    })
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
    let (_parsed, base_url, _host) = http_base(url)?;
    let client = http_client()?;
    list_sessions_with(&client, &base_url, token, limit, offset).map_err(|failure| match failure {
        HttpFailure::Auth => ProtocolError::Auth(
            "Remote session list was rejected (authentication missing, expired, or not allowed)."
                .to_owned(),
        ),
        HttpFailure::Other(error) => error,
    })
}

fn list_sessions_with(
    client: &reqwest::blocking::Client,
    base_url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<PaginatedSessions, HttpFailure> {
    let url = format!(
        "{base_url}/api/sessions?limit={limit}&offset={offset}&min_messages=0&archived=exclude&order=recent&exclude_sources=cron"
    );
    let mut request = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(30));
    if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
        request = request.header("X-Hermes-Session-Token", token);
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

/// Ask a remote gateway whether it requires auth and which interactive providers it offers.
/// Read-only: sends no credentials.
pub fn probe_remote_auth(url: &str) -> Result<RemoteAuthInfo, ProtocolError> {
    let (_parsed, base_url, display_host) = http_base(url)?;
    let client = http_client()?;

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
    if username.trim().is_empty() || password.is_empty() {
        return Err(ProtocolError::Auth(
            "Enter both username and password.".to_owned(),
        ));
    }
    let (_parsed, base_url, display_host) = http_base(url)?;
    let client = http_client()?;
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
        client: Mutex::new(client),
        login: Some(StoredLogin {
            provider: provider.to_owned(),
            username: username.trim().to_owned(),
            password: password.to_owned(),
        }),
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
    let (parsed, base_url, display_host) = http_base(url).ok()?;
    let host = parsed.host_str()?.to_owned();
    for candidate in hermes_cookie_db_candidates() {
        if let Some(session) = import_session_from_cookie_db_parts(
            &candidate,
            &parsed,
            &base_url,
            &display_host,
            &host,
        ) {
            return Some(session);
        }
    }
    None
}

/// Import an existing Hermes Desktop session from an explicit Chromium cookie DB path. Used by
/// tests and by `HERMES_RUNE_HERMES_COOKIE_DB` overrides.
pub fn import_session_from_cookie_db(db_path: &Path, url: &str) -> Option<RemoteSession> {
    let (parsed, base_url, display_host) = http_base(url).ok()?;
    let host = parsed.host_str()?.to_owned();
    import_session_from_cookie_db_parts(db_path, &parsed, &base_url, &display_host, &host)
}

fn import_session_from_cookie_db_parts(
    db_path: &Path,
    parsed_url: &Url,
    base_url: &str,
    display_host: &str,
    host: &str,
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
    let client = http_client_with_jar(Some(jar)).ok()?;
    Some(RemoteSession {
        base_url: base_url.to_owned(),
        display_host: display_host.to_owned(),
        client: Mutex::new(client),
        login: None,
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
