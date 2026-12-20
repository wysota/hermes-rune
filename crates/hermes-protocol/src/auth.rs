//! Remote gateway sign-in for password-protected Hermes Webapp/gateway deployments.
//!
//! Flow (matches the browser-hosted Hermes Desktop):
//! 1. `GET  {base}/api/status` → whether authentication is required.
//! 2. `GET  {base}/api/auth/providers` → interactive providers and whether they support password login.
//! 3. `POST {base}/auth/password-login` `{provider, username, password}` → session cookies.
//! 4. `POST {base}/api/webapp/socket-ticket?socket=gateway` (cookie-authenticated) → one-use ticket.
//! 5. Dial `ws(s)://{base}/api/ws?native_dial=browser&ticket=…`.
//!
//! Basic-auth gateways sign session cookies with a per-process secret unless the operator sets
//! `HERMES_DASHBOARD_BASIC_AUTH_SECRET`, so restarting the gateway invalidates the cookie jar.
//! [`RemoteSession`] therefore keeps the login (provider, username, password) in memory for this
//! process only and transparently signs in again on a 401/403 before retrying a ticket mint or a
//! session-list request. Credentials are never logged, displayed, or written to disk.

use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::attach::GatewayTarget;
use crate::error::ProtocolError;
use crate::model::PaginatedSessions;

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const BROWSER_NATIVE_DIAL: &str = "browser";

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
        ws_url
            .query_pairs_mut()
            .append_pair("native_dial", BROWSER_NATIVE_DIAL)
            .append_pair("ticket", ticket);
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
    let ticket_url = format!("{base_url}/api/webapp/socket-ticket?socket=gateway");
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
    reqwest::blocking::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(format!("hermes-rune/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| {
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
