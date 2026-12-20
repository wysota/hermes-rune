//! Remote gateway sign-in for password-protected Hermes Webapp/gateway deployments.
//!
//! Flow (matches the browser-hosted Hermes Desktop):
//! 1. `GET  {base}/api/status` → whether authentication is required.
//! 2. `GET  {base}/api/auth/providers` → interactive providers and whether they support password login.
//! 3. `POST {base}/auth/password-login` `{provider, username, password}` → session cookies.
//! 4. `POST {base}/api/webapp/socket-ticket?socket=gateway` (cookie-authenticated) → one-use ticket.
//! 5. Dial `ws(s)://{base}/api/ws?native_dial=browser&ticket=…`.
//!
//! The password is exchanged for cookies inside one HTTP client and is never stored on
//! [`RemoteSession`], logged, or written to disk. The session can mint fresh tickets for
//! reconnects until the remote expires the session cookie.

use std::fmt;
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

/// A signed-in remote gateway holding only the session cookie jar and HTTP client. It can mint a
/// fresh one-use WebSocket ticket for every dial without retaining the user's password.
pub struct RemoteSession {
    base_url: String,
    display_host: String,
    client: reqwest::blocking::Client,
}

impl fmt::Debug for RemoteSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteSession")
            .field("base_url", &self.base_url)
            .field("display_host", &self.display_host)
            .field("client", &"<cookie session>")
            .finish()
    }
}

impl RemoteSession {
    /// Normalised HTTP(S) base URL (prefix included, no trailing slash).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn display_host(&self) -> &str {
        &self.display_host
    }

    /// Read one page of the authoritative session list through the signed-in HTTP session.
    pub fn list_sessions(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<PaginatedSessions, ProtocolError> {
        list_sessions_with(&self.client, &self.base_url, None, limit, offset)
    }

    /// Mint a fresh one-use gateway socket ticket and return the browser-compatible dial target.
    pub fn gateway_target(&self) -> Result<GatewayTarget, ProtocolError> {
        let ticket_url = format!("{}/api/webapp/socket-ticket?socket=gateway", self.base_url);
        let response = self
            .client
            .post(&ticket_url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .map_err(|error| {
                ProtocolError::Auth(format!(
                    "Could not request a gateway socket ticket: {}",
                    transport_reason(&error)
                ))
            })?;
        let status = response.status();
        if !status.is_success() {
            let message = error_message(response);
            return Err(ProtocolError::Auth(match status.as_u16() {
                401 | 403 => "Remote sign-in expired or was rejected. Sign in again.".to_owned(),
                _ => format!(
                    "Gateway refused the socket ticket (HTTP {}): {message}",
                    status.as_u16()
                ),
            }));
        }
        let body: TicketBody = response.json().map_err(|error| {
            ProtocolError::Auth(format!(
                "Gateway returned an invalid socket ticket: {error}"
            ))
        })?;
        let ticket = body.ticket.trim();
        if ticket.is_empty() {
            return Err(ProtocolError::Auth(
                "Gateway returned an empty socket ticket.".to_owned(),
            ));
        }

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
            ProtocolError::Auth(format!("Could not initialize the HTTP client: {error}"))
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
    list_sessions_with(&client, &base_url, token, limit, offset)
}

fn list_sessions_with(
    client: &reqwest::blocking::Client,
    base_url: &str,
    token: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<PaginatedSessions, ProtocolError> {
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
        ProtocolError::Auth(format!(
            "Could not list remote sessions: {}",
            transport_reason(&error)
        ))
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(ProtocolError::Auth(format!(
            "Remote session list failed (HTTP {}): {}",
            status.as_u16(),
            error_message(response)
        )));
    }
    response.json::<PaginatedSessions>().map_err(|error| {
        ProtocolError::Auth(format!(
            "Remote gateway returned an invalid session list: {error}"
        ))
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
            ProtocolError::Auth(format!(
                "Could not reach remote gateway {base_url}: {}",
                transport_reason(&error)
            ))
        })?;
    let status_code = response.status();
    if !status_code.is_success() {
        return Err(ProtocolError::Auth(format!(
            "Remote gateway status check failed (HTTP {}): {}",
            status_code.as_u16(),
            error_message(response)
        )));
    }
    let status: StatusBody = response.json().map_err(|error| {
        ProtocolError::Auth(format!(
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
            ProtocolError::Auth(format!(
                "Remote gateway requires sign-in, but its provider list is unreachable: {}",
                transport_reason(&error)
            ))
        })?;
    let code = response.status();
    if !code.is_success() {
        return Err(ProtocolError::Auth(format!(
            "Remote gateway requires sign-in, but did not advertise an interactive provider (HTTP {}): {}",
            code.as_u16(),
            error_message(response)
        )));
    }
    let body: ProvidersBody = response.json().map_err(|error| {
        ProtocolError::Auth(format!(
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
            ProtocolError::Auth(format!(
                "Could not reach the sign-in endpoint on {display_host}: {}",
                transport_reason(&error)
            ))
        })?;
    let code = response.status();
    if !code.is_success() {
        let message = error_message(response);
        let friendly = match code.as_u16() {
            401 => "Invalid username or password.".to_owned(),
            404 => "This gateway no longer offers that sign-in method. Reopen the sign-in screen and try again.".to_owned(),
            429 => "Too many sign-in attempts. Wait a moment and try again.".to_owned(),
            503 => "The gateway's sign-in service is temporarily unavailable.".to_owned(),
            403 => format!("The gateway refused the sign-in request: {message}"),
            other => format!("Sign-in failed (HTTP {other}): {message}"),
        };
        return Err(ProtocolError::Auth(friendly));
    }

    Ok(RemoteSession {
        base_url,
        display_host,
        client,
    })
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
