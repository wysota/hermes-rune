//! RFC 8252 native-app OAuth helpers for a Hermes gateway: PKCE, state, loopback callback,
//! token exchange/refresh and the `/auth/native/*` URLs. Tokens stay in memory; this module
//! never writes them to disk or logs them.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use url::Url;

use crate::attach::normalize_remote_headers;
use crate::auth::{OAuthTokens, encode_base64};
use crate::error::ProtocolError;

/// The status `auth_flows` entry that advertises the native browser flow.
pub const NATIVE_FLOW_ID: &str = "native_pkce";
/// Whole interactive login deadline (matches the gateway's pending TTL).
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
    pub method: &'static str,
}

impl fmt::Debug for PkcePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkcePair")
            .field("verifier", &"<redacted>")
            .field("challenge", &self.challenge)
            .field("method", &self.method)
            .finish()
    }
}

fn base64url(bytes: &[u8]) -> String {
    encode_base64(bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn random_bytes(len: usize) -> Result<Vec<u8>, ProtocolError> {
    let rng = SystemRandom::new();
    let mut bytes = vec![0u8; len];
    rng.fill(&mut bytes).map_err(|_| {
        ProtocolError::Transport("Could not generate secure sign-in randomness.".to_owned())
    })?;
    Ok(bytes)
}

/// Generate a 32-byte base64url verifier and its S256 challenge (RFC 7636).
pub fn generate_pkce_pair() -> Result<PkcePair, ProtocolError> {
    let verifier = base64url(&random_bytes(32)?);
    let challenge = base64url(digest(&SHA256, verifier.as_bytes()).as_ref());
    Ok(PkcePair {
        verifier,
        challenge,
        method: "S256",
    })
}

/// Generate a high-entropy CSRF state value for the loopback round trip.
pub fn generate_state() -> Result<String, ProtocolError> {
    Ok(base64url(&random_bytes(24)?))
}

#[derive(Debug, Clone)]
pub struct NativeAuthorizeParams<'a> {
    pub challenge: &'a str,
    pub redirect_uri: &'a str,
    pub state: &'a str,
    pub provider: Option<&'a str>,
}

pub(crate) fn endpoint_url(base_url: &str, suffix: &str) -> Result<Url, ProtocolError> {
    let raw = base_url.trim();
    if raw.is_empty() {
        return Err(ProtocolError::Config("gateway URL is empty".to_owned()));
    }
    let mut parsed = Url::parse(raw)
        .map_err(|error| ProtocolError::Config(format!("gateway URL is not valid: {error}")))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(ProtocolError::Config(format!(
                "native sign-in needs an http(s) gateway URL, got `{other}`"
            )));
        }
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ProtocolError::Config(
            "gateway URL must not include a username or password".to_owned(),
        ));
    }
    let prefix = parsed.path().trim_end_matches('/');
    parsed.set_path(&format!("{prefix}{suffix}"));
    parsed.set_query(None);
    parsed.set_fragment(None);
    Ok(parsed)
}

/// Build the gateway `/auth/native/authorize` URL opened in the system browser.
pub fn build_native_authorize_url(
    base_url: &str,
    params: &NativeAuthorizeParams<'_>,
) -> Result<String, ProtocolError> {
    let mut url = endpoint_url(base_url, "/auth/native/authorize")?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("code_challenge", params.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("redirect_uri", params.redirect_uri)
            .append_pair("state", params.state);
        if let Some(provider) = params
            .provider
            .map(str::trim)
            .filter(|provider| !provider.is_empty())
        {
            query.append_pair("provider", provider);
        }
    }
    Ok(url.to_string())
}

/// The gateway `/auth/native/token` endpoint URL.
pub fn native_token_url(base_url: &str) -> Result<String, ProtocolError> {
    Ok(endpoint_url(base_url, "/auth/native/token")?.to_string())
}

/// The gateway `/auth/native/refresh` endpoint URL.
pub fn native_refresh_url(base_url: &str) -> Result<String, ProtocolError> {
    Ok(endpoint_url(base_url, "/auth/native/refresh")?.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopbackError {
    Cancelled(String),
    Rejected(String),
    StateMismatch,
    MissingCode,
    InvalidRequest(String),
    TimedOut,
    Io(String),
}

impl fmt::Display for LoopbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled(detail) => {
                write!(f, "Sign-in was cancelled in the browser ({detail}).")
            }
            Self::Rejected(message) => write!(f, "{message}"),
            Self::StateMismatch => {
                write!(f, "Loopback callback state mismatch (possible CSRF).")
            }
            Self::MissingCode => write!(f, "Loopback callback missing authorization code."),
            Self::InvalidRequest(message) => write!(f, "Invalid loopback callback: {message}"),
            Self::TimedOut => write!(f, "Browser sign-in timed out. Start sign-in again."),
            Self::Io(message) => write!(f, "Loopback sign-in listener failed: {message}"),
        }
    }
}

impl std::error::Error for LoopbackError {}

impl From<LoopbackError> for ProtocolError {
    fn from(error: LoopbackError) -> Self {
        match error {
            LoopbackError::TimedOut | LoopbackError::Io(_) => {
                ProtocolError::Transport(error.to_string())
            }
            _ => ProtocolError::Auth(error.to_string()),
        }
    }
}

fn parse_loopback_url(request_url: &str) -> Result<Url, LoopbackError> {
    let raw = request_url.trim();
    if raw.starts_with("http://") || raw.starts_with("https://") {
        Url::parse(raw).map_err(|error| LoopbackError::InvalidRequest(error.to_string()))
    } else {
        Url::parse(&format!("http://127.0.0.1{raw}"))
            .map_err(|error| LoopbackError::InvalidRequest(error.to_string()))
    }
}

fn query_value(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

/// Parse and validate the browser's loopback redirect. State is checked for both code and error
/// redirects; a foreign state is rejected before a forged cancel/reject can end the flow.
pub fn parse_loopback_callback(
    request_url: &str,
    expected_state: &str,
) -> Result<String, LoopbackError> {
    let parsed = parse_loopback_url(request_url)?;
    let state = query_value(&parsed, "state").unwrap_or_default();
    let state_ok = !expected_state.is_empty() && state == expected_state;
    if let Some(error) = query_value(&parsed, "error").filter(|error| !error.is_empty()) {
        if !state_ok {
            return Err(LoopbackError::StateMismatch);
        }
        let description = query_value(&parsed, "error_description").unwrap_or_default();
        if error == "access_denied" {
            return Err(LoopbackError::Cancelled(if description.is_empty() {
                error
            } else {
                format!("{error}: {description}")
            }));
        }
        return Err(LoopbackError::Rejected(format!(
            "Gateway rejected native login: {error}{}",
            if description.is_empty() {
                String::new()
            } else {
                format!(" ({description})")
            }
        )));
    }
    let code = query_value(&parsed, "code").unwrap_or_default();
    if code.trim().is_empty() {
        return Err(LoopbackError::MissingCode);
    }
    if !state_ok {
        return Err(LoopbackError::StateMismatch);
    }
    Ok(code)
}

/// Normalize `/auth/native/token` (or refresh) JSON. Accepts snake_case and camelCase aliases;
/// rejects a response without an access token rather than storing junk.
pub fn parse_token_response(
    body: &Value,
    login_id_header: Option<&str>,
) -> Result<OAuthTokens, ProtocolError> {
    let text = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|key| body.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let access_token = text(&["access_token", "accessToken"]).ok_or_else(|| {
        ProtocolError::Auth("Gateway token response missing access_token.".to_owned())
    })?;
    let refresh_token = text(&["refresh_token", "refreshToken"]).unwrap_or_default();
    let expires_at = ["expires_at", "expiresAt"]
        .iter()
        .find_map(|key| body.get(*key).and_then(Value::as_f64))
        .unwrap_or(0.0);
    let provider = text(&["provider"]).unwrap_or_default();
    let user_id = text(&["user_id", "userId"])
        .or_else(|| {
            body.get("user")
                .and_then(|user| user.get("id"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let login_id = login_id_header
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| text(&["login_id", "loginId"]))
        .unwrap_or_default();
    Ok(OAuthTokens {
        access_token,
        refresh_token,
        expires_at,
        provider,
        user_id,
        login_id,
    })
}

pub struct PendingNativeLogin {
    listener: TcpListener,
    base_url: String,
    pub authorize_url: String,
    pub redirect_uri: String,
    pub state: String,
    pub verifier: String,
}

impl fmt::Debug for PendingNativeLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingNativeLogin")
            .field("listener", &"<loopback listener>")
            .field("base_url", &self.base_url)
            .field("authorize_url", &"<redacted>")
            .field("redirect_uri", &self.redirect_uri)
            .field("state", &"<redacted>")
            .field("verifier", &"<redacted>")
            .finish()
    }
}

#[derive(Clone)]
pub struct NativeLoginCallback {
    pub code: String,
    pub verifier: String,
    pub base_url: String,
}

impl fmt::Debug for NativeLoginCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeLoginCallback")
            .field("code", &"<redacted>")
            .field("verifier", &"<redacted>")
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl NativeLoginCallback {
    /// Exchange the one-time code at `/auth/native/token` using our PKCE verifier.
    pub fn exchange(self) -> Result<OAuthTokens, ProtocolError> {
        self.exchange_with_headers(std::iter::empty::<(String, String)>())
    }

    /// Exchange the one-time code sending the gateway connection headers (for example
    /// Cloudflare Access headers) on the token endpoint request.
    pub fn exchange_with_headers(
        self,
        headers: impl IntoIterator<Item = (String, String)>,
    ) -> Result<OAuthTokens, ProtocolError> {
        exchange_native_code(&self.base_url, &self.code, &self.verifier, headers)
    }
}

/// Bind the ephemeral `127.0.0.1` loopback listener and build the authorize URL. The listener is
/// closed as soon as `wait_for_code` returns (success, cancel or timeout).
pub fn start_native_login(
    base_url: &str,
    provider: Option<&str>,
) -> Result<PendingNativeLogin, ProtocolError> {
    let pkce = generate_pkce_pair()?;
    let state = generate_state()?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| {
        ProtocolError::Transport(format!("Could not bind loopback sign-in listener: {error}"))
    })?;
    let port = listener
        .local_addr()
        .map_err(|error| {
            ProtocolError::Transport(format!("Could not read loopback listener address: {error}"))
        })?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let authorize_url = build_native_authorize_url(
        base_url,
        &NativeAuthorizeParams {
            challenge: &pkce.challenge,
            redirect_uri: &redirect_uri,
            state: &state,
            provider,
        },
    )?;
    Ok(PendingNativeLogin {
        listener,
        base_url: base_url.trim_end_matches('/').to_owned(),
        authorize_url,
        redirect_uri,
        state,
        verifier: pkce.verifier,
    })
}

impl PendingNativeLogin {
    /// Wait for the loopback callback, polling the cancellation flag and enforcing `timeout`.
    pub fn wait_for_code(
        self,
        timeout: Duration,
        cancelled: &AtomicBool,
    ) -> Result<NativeLoginCallback, LoopbackError> {
        let _ = self.listener.set_nonblocking(true);
        let deadline = Instant::now() + timeout;
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(LoopbackError::Cancelled("cancelled".to_owned()));
            }
            if Instant::now() >= deadline {
                return Err(LoopbackError::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    match handle_loopback_connection(stream, &self.state) {
                        Ok(Some(code)) => {
                            return Ok(NativeLoginCallback {
                                code,
                                verifier: self.verifier,
                                base_url: self.base_url,
                            });
                        }
                        Ok(None) => continue,
                        Err(error) => return Err(error),
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(error) => return Err(LoopbackError::Io(error.to_string())),
            }
        }
    }
}

fn read_request_target(stream: &mut TcpStream) -> Result<Option<String>, LoopbackError> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 512];
    while buffer.len() < 8192 {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| LoopbackError::Io(error.to_string()))?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let line_end = buffer
        .windows(2)
        .position(|window| window == b"\r\n")
        .unwrap_or(buffer.len());
    let line = String::from_utf8_lossy(&buffer[..line_end]);
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" || target.is_empty() {
        return Ok(None);
    }
    Ok(Some(target.to_owned()))
}

fn write_html_response(stream: &mut TcpStream, status: u16, reason: &str, heading: &str) {
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{heading} · Hermes</title><style>body{{margin:0;background:#f2f2f2;color:#0000f2;font:16px/1.5 system-ui,sans-serif}}main{{display:grid;place-content:center;min-height:100svh;padding:24px;text-align:center}}h1{{margin:0;font:300 32px/1.2 sans-serif;letter-spacing:-.02em}}p{{margin:12px 0 0}}@media(prefers-color-scheme:dark){{body{{background:#0000f2;color:#f2f2f2}}}}</style></head><body><main><h1>{heading}</h1><p>You can close this tab and return to Hermes.</p></main></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn write_text_response(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

/// Handle one browser request. Returns `Ok(None)` for unrelated paths / foreign-state probes so
/// the listener keeps waiting; returns `Ok(Some(code))` or a callback error only for our state.
fn handle_loopback_connection(
    mut stream: TcpStream,
    expected_state: &str,
) -> Result<Option<String>, LoopbackError> {
    let target = match read_request_target(&mut stream) {
        Ok(Some(target)) => target,
        Ok(None) => {
            write_text_response(&mut stream, 400, "Bad Request", "Bad request");
            return Ok(None);
        }
        // A browser preconnect or unrelated local process can connect and stay silent (or
        // send garbage until the per-connection read timeout). Drop that connection only and
        // keep waiting for the real authorization callback.
        Err(_) => return Ok(None),
    };
    let parsed = match parse_loopback_url(&target) {
        Ok(url) => url,
        Err(_) => {
            write_text_response(&mut stream, 400, "Bad Request", "Bad request");
            return Ok(None);
        }
    };
    if parsed.path() != "/callback" {
        write_text_response(&mut stream, 404, "Not Found", "Not found");
        return Ok(None);
    }
    let state = query_value(&parsed, "state").unwrap_or_default();
    if expected_state.is_empty() || state != expected_state {
        write_text_response(
            &mut stream,
            400,
            "Bad Request",
            "This sign-in link is no longer valid.",
        );
        return Ok(None);
    }
    match parse_loopback_callback(&target, expected_state) {
        Ok(code) => {
            write_html_response(&mut stream, 200, "OK", "Signed in to Hermes");
            Ok(Some(code))
        }
        Err(error) => {
            let heading = if matches!(error, LoopbackError::Cancelled(_)) {
                "Sign-in cancelled"
            } else {
                "Sign-in did not complete"
            };
            write_html_response(&mut stream, 200, "OK", heading);
            Err(error)
        }
    }
}

fn token_endpoint_body(response: reqwest::blocking::Response) -> String {
    let status = response.status();
    let text = response.text().unwrap_or_default();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return status
            .canonical_reason()
            .unwrap_or("request failed")
            .to_owned();
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|value| {
            value
                .get("detail")
                .or_else(|| value.get("error_description"))
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| trimmed.chars().take(200).collect())
}

/// Result of checking the browser authorize URL with the gateway's connection headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAuthorizeLaunch {
    /// URL that should be opened in the system browser.
    pub url: String,
    /// True when the gateway answered with a redirect to an external identity provider after
    /// receiving the connection headers; the browser can open that provider URL directly.
    pub resolved_redirect: bool,
    /// Set when custom headers are configured but the gateway serves its authorize page itself;
    /// browsers cannot attach custom headers to that page. The original URL is still returned so
    /// the user can try, with a clear fallback message.
    pub browser_limitation: Option<String>,
}

const NATIVE_AUTHORIZE_REDIRECT_LIMIT: usize = 5;

pub(crate) fn http_client_with_headers(
    headers: &BTreeMap<String, String>,
    action: &str,
) -> Result<reqwest::blocking::Client, ProtocolError> {
    let mut default_headers = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| ProtocolError::Config(format!("invalid request header `{name}`")))?;
        let mut header_value = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
            ProtocolError::Config(format!("invalid value for request header `{name}`"))
        })?;
        header_value.set_sensitive(true);
        default_headers.insert(header_name, header_value);
    }
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(8))
        .user_agent(format!("hermes-rune/{}", env!("CARGO_PKG_VERSION")));
    if !default_headers.is_empty() {
        builder = builder.default_headers(default_headers);
    }
    builder.build().map_err(|error| {
        ProtocolError::Transport(format!(
            "Could not initialize the HTTP client for {action}: {error}"
        ))
    })
}

fn async_http_client_with_headers(
    headers: &BTreeMap<String, String>,
    action: &str,
) -> Result<reqwest::Client, ProtocolError> {
    let mut default_headers = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| ProtocolError::Config(format!("invalid request header `{name}`")))?;
        let mut header_value = reqwest::header::HeaderValue::from_str(value).map_err(|_| {
            ProtocolError::Config(format!("invalid value for request header `{name}`"))
        })?;
        header_value.set_sensitive(true);
        default_headers.insert(header_name, header_value);
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(8))
        .user_agent(format!("hermes-rune/{}", env!("CARGO_PKG_VERSION")));
    if !default_headers.is_empty() {
        builder = builder.default_headers(default_headers);
    }
    builder.build().map_err(|error| {
        ProtocolError::Transport(format!(
            "Could not initialize the HTTP client for {action}: {error}"
        ))
    })
}

async fn async_token_endpoint_body(response: reqwest::Response) -> String {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return status
            .canonical_reason()
            .unwrap_or("request failed")
            .to_owned();
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .and_then(|value| {
            value
                .get("detail")
                .or_else(|| value.get("error_description"))
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| trimmed.chars().take(200).collect())
}

fn url_origin(url: &Url) -> (&str, Option<&str>, Option<u16>) {
    (url.scheme(), url.host_str(), url.port_or_known_default())
}

fn same_origin(a: &Url, b: &Url) -> bool {
    url_origin(a) == url_origin(b)
}

/// Resolve a gateway `/auth/native/authorize` URL before opening the system browser.
///
/// Browsers cannot attach custom connection headers (for example Cloudflare Access) to a URL
/// opened from the desktop app. When headers are configured, this helper performs a GET on the
/// gateway authorize endpoint with those headers and follows only same-origin redirects. If the
/// gateway redirects to an external identity provider, that provider URL is returned for the
/// browser to open. Custom headers are never sent to a different origin.
///
/// A 401/403 from the gateway becomes a clear error; a gateway-hosted 2xx authorize page returns
/// the original URL with [`NativeAuthorizeLaunch::browser_limitation`] explaining the browser
/// limitation. With no custom headers no network request is made and the URL is returned as-is.
pub fn resolve_native_authorize_url(
    base_url: &str,
    authorize_url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<NativeAuthorizeLaunch, ProtocolError> {
    resolve_native_authorize_url_inner(base_url, authorize_url, headers, None)
}

/// Cancellable variant used by the interactive sign-in worker. The blocking preflight runs on a
/// helper thread so cancelling returns promptly even while a gateway request is in flight; the
/// worker result is ignored once the cancel flag is observed.
pub fn resolve_native_authorize_url_with_cancel(
    base_url: &str,
    authorize_url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<NativeAuthorizeLaunch, ProtocolError> {
    let Some(cancel) = cancel else {
        return resolve_native_authorize_url_inner(base_url, authorize_url, headers, None);
    };
    if cancel.load(Ordering::Acquire) {
        return Err(ProtocolError::Rejected(
            "Browser sign-in cancelled.".to_owned(),
        ));
    }
    let headers: Vec<(String, String)> = headers.into_iter().collect();
    let base_url = base_url.to_owned();
    let authorize_url = authorize_url.to_owned();
    let thread_cancel = cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("hermes oauth preflight".to_owned())
        .spawn(move || {
            let result = resolve_native_authorize_url_inner(
                &base_url,
                &authorize_url,
                headers,
                Some(&thread_cancel),
            );
            let _ = tx.send(result);
        })
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not start browser sign-in preflight: {error}"
            ))
        })?;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(ProtocolError::Rejected(
                "Browser sign-in cancelled.".to_owned(),
            ));
        }
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(ProtocolError::Transport(
                    "Browser sign-in preflight stopped unexpectedly.".to_owned(),
                ));
            }
        }
    }
}

fn resolve_native_authorize_url_inner(
    base_url: &str,
    authorize_url: &str,
    headers: impl IntoIterator<Item = (String, String)>,
    cancel: Option<&AtomicBool>,
) -> Result<NativeAuthorizeLaunch, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(ProtocolError::Rejected(
            "Browser sign-in cancelled.".to_owned(),
        ));
    }
    let authorize = Url::parse(authorize_url.trim())
        .map_err(|error| ProtocolError::Config(format!("authorize URL is not valid: {error}")))?;
    if !matches!(authorize.scheme(), "http" | "https") {
        return Err(ProtocolError::Config(format!(
            "authorize URL must be http(s), got `{}`",
            authorize.scheme()
        )));
    }
    if headers.is_empty() {
        return Ok(NativeAuthorizeLaunch {
            url: authorize.to_string(),
            resolved_redirect: false,
            browser_limitation: None,
        });
    }
    let gateway = Url::parse(base_url.trim())
        .map_err(|error| ProtocolError::Config(format!("gateway URL is not valid: {error}")))?;
    if !same_origin(&gateway, &authorize) {
        return Err(ProtocolError::Config(
            "authorize URL does not match the gateway origin; refusing to send connection headers."
                .to_owned(),
        ));
    }
    if let Some(cancel) = cancel {
        return resolve_native_authorize_url_async(&gateway, &authorize, &headers, cancel);
    }
    let client = http_client_with_headers(&headers, "browser sign-in preflight")?;
    let mut current = authorize.clone();
    for _ in 0..=NATIVE_AUTHORIZE_REDIRECT_LIMIT {
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(ProtocolError::Rejected(
                "Browser sign-in cancelled.".to_owned(),
            ));
        }
        let response = client.get(current.as_str()).send().map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not prepare browser sign-in with connection headers: {error}"
            ))
        })?;
        let status = response.status();
        let code = status.as_u16();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    ProtocolError::Auth(format!(
                        "Gateway browser sign-in redirected without a Location header (HTTP {code})."
                    ))
                })?;
            let target = current.join(location).map_err(|error| {
                ProtocolError::Auth(format!(
                    "Gateway browser sign-in returned an invalid redirect: {error}"
                ))
            })?;
            if !matches!(target.scheme(), "http" | "https") {
                return Err(ProtocolError::Auth(format!(
                    "Gateway browser sign-in redirected to unsupported scheme `{}`.",
                    target.scheme()
                )));
            }
            if !same_origin(&gateway, &target) {
                return Ok(NativeAuthorizeLaunch {
                    url: target.to_string(),
                    resolved_redirect: true,
                    browser_limitation: None,
                });
            }
            current = target;
            continue;
        }
        if code == 401 || code == 403 {
            return Err(ProtocolError::Auth(format!(
                "Gateway requires custom connection headers for browser sign-in (HTTP {code}), but \
                 browsers cannot send them to the authorize page. Sign in with Hermes Desktop, use \
                 password sign-in, or configure a static deployment token instead."
            )));
        }
        if status.is_success() {
            // The gateway served its own authorize page. Probe the same URL without custom
            // headers to see whether a normal browser can load it; only report the limitation
            // when the page actually depends on those headers.
            let public_page = browser_can_open_authorize(&authorize);
            return Ok(NativeAuthorizeLaunch {
                url: authorize.to_string(),
                resolved_redirect: false,
                browser_limitation: if public_page {
                    None
                } else {
                    Some(
                        "This gateway serves its browser sign-in page directly, and browsers \
                         cannot attach custom connection headers to it. If the page is blocked, \
                         sign in with Hermes Desktop, use password sign-in, or configure a static \
                         deployment token."
                            .to_owned(),
                    )
                },
            });
        }
        let message = token_endpoint_body(response);
        return Err(if code >= 500 || code == 408 || code == 429 {
            ProtocolError::Transport(format!(
                "Gateway is temporarily unavailable during browser sign-in preflight (HTTP {code}): {message}"
            ))
        } else {
            ProtocolError::Auth(format!(
                "Gateway refused browser sign-in preflight (HTTP {code}): {message}"
            ))
        });
    }
    Err(ProtocolError::Auth(format!(
        "Gateway browser sign-in redirected more than {NATIVE_AUTHORIZE_REDIRECT_LIMIT} times."
    )))
}

fn resolve_native_authorize_url_async(
    gateway: &Url,
    authorize: &Url,
    headers: &BTreeMap<String, String>,
    cancel: &AtomicBool,
) -> Result<NativeAuthorizeLaunch, ProtocolError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not start browser sign-in preflight runtime: {error}"
            ))
        })?;
    runtime.block_on(async {
        let client = async_http_client_with_headers(headers, "browser sign-in preflight")?;
        let mut current = authorize.clone();
        for _ in 0..=NATIVE_AUTHORIZE_REDIRECT_LIMIT {
            if cancel.load(Ordering::Acquire) {
                return Err(ProtocolError::Rejected(
                    "Browser sign-in cancelled.".to_owned(),
                ));
            }
            let mut request = Box::pin(client.get(current.as_str()).send());
            let response = loop {
                tokio::select! {
                    result = &mut request => {
                        break result.map_err(|error| {
                            ProtocolError::Transport(format!(
                                "Could not prepare browser sign-in with connection headers: {error}"
                            ))
                        })?;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {
                        if cancel.load(Ordering::Acquire) {
                            // Dropping `request` aborts the in-flight HTTP connection and ends the
                            // preflight worker promptly instead of waiting for its timeout.
                            return Err(ProtocolError::Rejected(
                                "Browser sign-in cancelled.".to_owned(),
                            ));
                        }
                    }
                }
            };
            let status = response.status();
            let code = status.as_u16();
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        ProtocolError::Auth(format!(
                            "Gateway browser sign-in redirected without a Location header (HTTP {code})."
                        ))
                    })?;
                let target = current.join(location).map_err(|error| {
                    ProtocolError::Auth(format!(
                        "Gateway browser sign-in returned an invalid redirect: {error}"
                    ))
                })?;
                if !matches!(target.scheme(), "http" | "https") {
                    return Err(ProtocolError::Auth(format!(
                        "Gateway browser sign-in redirected to unsupported scheme `{}`.",
                        target.scheme()
                    )));
                }
                if !same_origin(gateway, &target) {
                    return Ok(NativeAuthorizeLaunch {
                        url: target.to_string(),
                        resolved_redirect: true,
                        browser_limitation: None,
                    });
                }
                current = target;
                continue;
            }
            if code == 401 || code == 403 {
                return Err(ProtocolError::Auth(format!(
                    "Gateway requires custom connection headers for browser sign-in (HTTP {code}), but \
                     browsers cannot send them to the authorize page. Sign in with Hermes Desktop, use \
                     password sign-in, or configure a static deployment token instead."
                )));
            }
            if status.is_success() {
                let authorize_for_probe = authorize.clone();
                let public_page = tokio::task::spawn_blocking(move || {
                    browser_can_open_authorize(&authorize_for_probe)
                })
                .await
                .unwrap_or(false);
                return Ok(NativeAuthorizeLaunch {
                    url: authorize.to_string(),
                    resolved_redirect: false,
                    browser_limitation: if public_page {
                        None
                    } else {
                        Some(
                            "This gateway serves its browser sign-in page directly, and browsers \
                             cannot attach custom connection headers to it. If the page is blocked, \
                             sign in with Hermes Desktop, use password sign-in, or configure a static \
                             deployment token."
                                .to_owned(),
                        )
                    },
                });
            }
            let message = async_token_endpoint_body(response).await;
            return Err(if code >= 500 || code == 408 || code == 429 {
                ProtocolError::Transport(format!(
                    "Gateway is temporarily unavailable during browser sign-in preflight (HTTP {code}): {message}"
                ))
            } else {
                ProtocolError::Auth(format!(
                    "Gateway refused browser sign-in preflight (HTTP {code}): {message}"
                ))
            });
        }
        Err(ProtocolError::Auth(format!(
            "Gateway browser sign-in redirected more than {NATIVE_AUTHORIZE_REDIRECT_LIMIT} times."
        )))
    })
}

fn browser_can_open_authorize(authorize_url: &Url) -> bool {
    let Ok(client) = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(6))
        .user_agent(format!("hermes-rune/{}", env!("CARGO_PKG_VERSION")))
        .build()
    else {
        return false;
    };
    client
        .get(authorize_url.as_str())
        .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
        .send()
        .map(|response| response.status().is_success() || response.status().is_redirection())
        .unwrap_or(false)
}

fn post_native_tokens(
    url: &str,
    body: Value,
    action: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    let client = http_client_with_headers(&headers, action)?;
    let response = client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&body)
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach the gateway sign-in endpoint: {error}"
            ))
        })?;
    let status = response.status();
    let login_id = response
        .headers()
        .get("x-hermes-login-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if !status.is_success() {
        let code = status.as_u16();
        let message = token_endpoint_body(response);
        return Err(if code >= 500 || code == 408 || code == 429 {
            ProtocolError::Transport(format!(
                "Gateway is temporarily unavailable during {action} (HTTP {code}): {message}"
            ))
        } else {
            ProtocolError::Auth(format!("Gateway refused {action} (HTTP {code}): {message}"))
        });
    }
    let value: Value = response.json().map_err(|error| {
        ProtocolError::Transport(format!(
            "Gateway returned an invalid token response: {error}"
        ))
    })?;
    parse_token_response(&value, login_id.as_deref())
}

/// POST the one-time code + PKCE verifier to `/auth/native/token`.
pub fn exchange_native_code(
    base_url: &str,
    code: &str,
    code_verifier: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    if code.trim().is_empty() || code_verifier.trim().is_empty() {
        return Err(ProtocolError::Auth(
            "Native sign-in code and verifier are required.".to_owned(),
        ));
    }
    let url = native_token_url(base_url)?;
    post_native_tokens(
        &url,
        json!({"code": code, "code_verifier": code_verifier}),
        "native sign-in",
        headers,
    )
}

/// Exchange a native authorization code with explicit connection headers.
pub fn exchange_native_code_with_headers(
    base_url: &str,
    code: &str,
    code_verifier: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    exchange_native_code(base_url, code, code_verifier, headers)
}

/// Built-in cloud/portal endpoint selection for device-code sign-in.
pub const NOUS_PORTAL_BASE_URL: &str = "https://portal.nousresearch.com";
/// Upstream Hermes CLI client id accepted by Nous Portal's device flow.
pub const DEFAULT_DEVICE_CLIENT_ID: &str = "hermes-cli";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudAuthRegion {
    /// Use the gateway currently attached/configured for this sign-in card.
    Gateway,
    /// Use the hosted Nous Portal endpoint.
    NousPortal,
}

impl CloudAuthRegion {
    pub const ALL: [Self; 2] = [Self::Gateway, Self::NousPortal];

    pub fn id(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::NousPortal => "nous_portal",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gateway => "Gateway",
            Self::NousPortal => "Nous Portal",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "nous_portal" | "nous-portal" | "portal" | "nous" => Self::NousPortal,
            _ => Self::Gateway,
        }
    }

    /// Base URL for `/api/oauth/device/code` and `/api/oauth/token`.
    pub fn base_url(self, gateway_url: &str) -> String {
        match self {
            Self::Gateway => gateway_url.trim().trim_end_matches('/').to_owned(),
            Self::NousPortal => NOUS_PORTAL_BASE_URL.to_owned(),
        }
    }

    /// Client id sent to the device-code and token endpoints. The Portal default matches
    /// upstream Hermes (`hermes-cli`); gateway/custom providers keep their advertised name.
    pub fn client_id(self, provider: &str) -> String {
        match self {
            Self::NousPortal => DEFAULT_DEVICE_CLIENT_ID.to_owned(),
            Self::Gateway => {
                let provider = provider.trim();
                if provider.is_empty() {
                    DEFAULT_DEVICE_CLIENT_ID.to_owned()
                } else {
                    provider.to_owned()
                }
            }
        }
    }
}

/// RFC 8628 device authorization response (`POST /api/oauth/device/code` or compatible portal).
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceCodeResponse {
    /// Opaque device code used only for polling; keep it out of logs and Debug output.
    pub device_code: String,
    /// Short code the user enters at `verification_uri`.
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

impl fmt::Debug for DeviceCodeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceCodeResponse")
            .field("device_code", &"<redacted>")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("verification_uri_complete", &self.verification_uri_complete)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

/// Result of one device-code token poll.
#[derive(Debug, Clone)]
pub enum DevicePoll {
    /// User has not approved yet (`authorization_pending`); poll again after the interval.
    Pending,
    /// Provider asked to slow down (`slow_down`); wait the returned interval before retrying.
    SlowDown(Duration),
    /// User approved and tokens are ready.
    Authorized(OAuthTokens),
}

fn oauth_json_error(body: &Value) -> Option<String> {
    body.get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|error| {
            let detail = body
                .get("error_description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty());
            match detail {
                Some(detail) => format!("{error} ({detail})"),
                None => error.to_owned(),
            }
        })
}

/// Request a device-code grant from a Hermes Portal/cloud endpoint
/// (`POST {base}/api/oauth/device/code`). Custom connection headers are attached without
/// persisting or logging credentials.
pub fn request_device_code(
    base_url: &str,
    client_id: &str,
    scope: Option<&str>,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<DeviceCodeResponse, ProtocolError> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err(ProtocolError::Config(
            "device sign-in needs a client_id".to_owned(),
        ));
    }
    let url = endpoint_url(base_url, "/api/oauth/device/code")?.to_string();
    let headers = normalize_remote_headers(headers)?;
    let client = http_client_with_headers(&headers, "device authorization")?;
    let mut form = vec![("client_id", client_id)];
    if let Some(scope) = scope.map(str::trim).filter(|scope| !scope.is_empty()) {
        form.push(("scope", scope));
    }
    let response = client
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&form)
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!(
                "Could not reach the device sign-in endpoint: {error}"
            ))
        })?;
    let status = response.status();
    let value: Value = response.json().map_err(|error| {
        ProtocolError::Transport(format!(
            "Gateway returned an invalid device-code response: {error}"
        ))
    })?;
    if !status.is_success() {
        let detail = oauth_json_error(&value).unwrap_or_else(|| token_endpoint_body_text(&value));
        let code = status.as_u16();
        return Err(if code >= 500 || code == 408 || code == 429 {
            ProtocolError::Transport(format!(
                "Gateway is temporarily unavailable during device sign-in (HTTP {code}): {detail}"
            ))
        } else {
            ProtocolError::Auth(format!(
                "Gateway refused device sign-in (HTTP {code}): {detail}"
            ))
        });
    }
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let device_code = text("device_code")
        .or_else(|| text("deviceCode"))
        .ok_or_else(|| ProtocolError::Auth("Device response missing device_code.".to_owned()))?;
    let user_code = text("user_code")
        .or_else(|| text("userCode"))
        .ok_or_else(|| ProtocolError::Auth("Device response missing user_code.".to_owned()))?;
    let verification_uri = text("verification_uri")
        .or_else(|| text("verificationUri"))
        .or_else(|| text("verification_url"))
        .ok_or_else(|| {
            ProtocolError::Auth("Device response missing verification_uri.".to_owned())
        })?;
    let verification_uri_complete =
        text("verification_uri_complete").or_else(|| text("verificationUriComplete"));
    let expires_in = value
        .get("expires_in")
        .or_else(|| value.get("expiresIn"))
        .and_then(Value::as_u64)
        .filter(|seconds| *seconds > 0)
        .unwrap_or(600);
    let interval = value
        .get("interval")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .max(1);
    Ok(DeviceCodeResponse {
        device_code,
        user_code,
        verification_uri,
        verification_uri_complete,
        expires_in,
        interval,
    })
}

fn token_endpoint_body_text(value: &Value) -> String {
    oauth_json_error(value)
        .or_else(|| {
            value
                .get("detail")
                .or_else(|| value.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| value.to_string())
}

/// Poll the device token endpoint once (`POST {base}/api/oauth/token` with the RFC 8628
/// device_code grant). Pending/slow_down responses are returned as [`DevicePoll`], an approved
/// response yields in-memory tokens; terminal OAuth errors are returned as [`ProtocolError::Auth`].
pub fn poll_device_token(
    base_url: &str,
    client_id: &str,
    device_code: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<DevicePoll, ProtocolError> {
    let client_id = client_id.trim();
    if client_id.is_empty() || device_code.trim().is_empty() {
        return Err(ProtocolError::Config(
            "device token poll needs client_id and device_code".to_owned(),
        ));
    }
    let url = endpoint_url(base_url, "/api/oauth/token")?.to_string();
    let headers = normalize_remote_headers(headers)?;
    let client = http_client_with_headers(&headers, "device token poll")?;
    let response = client
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", client_id),
            ("device_code", device_code.trim()),
        ])
        .send()
        .map_err(|error| {
            ProtocolError::Transport(format!("Could not poll device sign-in token: {error}"))
        })?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    let value: Value = response.json().map_err(|error| {
        ProtocolError::Transport(format!(
            "Gateway returned an invalid device-token response: {error}"
        ))
    })?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return match error {
            "authorization_pending" => Ok(DevicePoll::Pending),
            "slow_down" => {
                let interval = value
                    .get("interval")
                    .and_then(Value::as_u64)
                    .or(retry_after)
                    .unwrap_or(5)
                    .max(1);
                Ok(DevicePoll::SlowDown(Duration::from_secs(interval)))
            }
            "expired_token" => Err(ProtocolError::Auth(
                "Device sign-in code expired; start sign-in again.".to_owned(),
            )),
            "access_denied" => Err(ProtocolError::Auth(
                "Device sign-in was denied in the browser.".to_owned(),
            )),
            other => Err(ProtocolError::Auth(format!(
                "Device sign-in failed: {}",
                oauth_json_error(&value).unwrap_or_else(|| other.to_owned())
            ))),
        };
    }
    if !status.is_success() {
        let detail = token_endpoint_body_text(&value);
        let code = status.as_u16();
        return Err(if code >= 500 || code == 408 || code == 429 {
            ProtocolError::Transport(format!(
                "Gateway is temporarily unavailable during device sign-in (HTTP {code}): {detail}"
            ))
        } else {
            ProtocolError::Auth(format!(
                "Gateway refused device sign-in (HTTP {code}): {detail}"
            ))
        });
    }
    let mut tokens = parse_token_response(&value, None)?;
    if tokens.expires_at <= 0.0
        && let Some(expires_in) = value
            .get("expires_in")
            .or_else(|| value.get("expiresIn"))
            .and_then(Value::as_f64)
            .filter(|seconds| *seconds > 0.0)
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs_f64())
            .unwrap_or(0.0);
        tokens.expires_at = now + expires_in;
    }
    Ok(DevicePoll::Authorized(tokens))
}

/// Poll until the user approves the device code, the code expires, cancellation is requested, or
/// a terminal error occurs. Sleeps between polls on this blocking worker thread; never writes
/// tokens to disk.
pub fn wait_for_device_token(
    base_url: &str,
    client_id: &str,
    device: &DeviceCodeResponse,
    headers: impl IntoIterator<Item = (String, String)>,
    cancel: Option<&AtomicBool>,
) -> Result<OAuthTokens, ProtocolError> {
    let headers: Vec<(String, String)> = headers.into_iter().collect();
    let deadline = Instant::now() + Duration::from_secs(device.expires_in);
    let mut interval = Duration::from_secs(device.interval.max(1));
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(ProtocolError::Auth("Device sign-in cancelled.".to_owned()));
        }
        if Instant::now() >= deadline {
            return Err(ProtocolError::Auth(
                "Device sign-in timed out; start sign-in again.".to_owned(),
            ));
        }
        // Send the same validated headers on every poll.
        match poll_device_token(
            base_url,
            client_id,
            &device.device_code,
            headers
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        )? {
            DevicePoll::Authorized(tokens) => return Ok(tokens),
            DevicePoll::Pending => {}
            DevicePoll::SlowDown(delay) => interval = delay.max(Duration::from_secs(1)),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ProtocolError::Auth(
                "Device sign-in timed out; start sign-in again.".to_owned(),
            ));
        }
        // Sleep in short slices so cancellation takes effect promptly even when the provider
        // asks for a long polling interval.
        let wake_at = Instant::now() + interval.min(remaining);
        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(ProtocolError::Auth("Device sign-in cancelled.".to_owned()));
            }
            let now = Instant::now();
            if now >= wake_at {
                break;
            }
            std::thread::sleep(Duration::from_millis(50).min(wake_at - now));
        }
    }
}

/// Refresh an OAuth token set at `/auth/native/refresh` (used by the auth lifecycle).
pub fn refresh_native_tokens(
    base_url: &str,
    refresh_token: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    if refresh_token.trim().is_empty() {
        return Err(ProtocolError::Auth(
            "OAuth session has no refresh token; sign in again.".to_owned(),
        ));
    }
    let url = native_refresh_url(base_url)?;
    post_native_tokens(
        &url,
        json!({"refresh_token": refresh_token}),
        "OAuth token refresh",
        headers,
    )
}

/// Refresh an OAuth token set with explicit connection headers.
pub fn refresh_native_tokens_with_headers(
    base_url: &str,
    refresh_token: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    refresh_native_tokens(base_url, refresh_token, headers)
}

/// Open a URL in the system browser without blocking on the browser process.
pub fn open_browser(url: &str) -> Result<(), ProtocolError> {
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        // No cmd.exe shell: URL metacharacters such as `&` must never be interpreted.
        let mut command = std::process::Command::new("rundll32.exe");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| {
            ProtocolError::Transport(format!("Could not open the system browser: {error}"))
        })?;
    // Reap the launcher in the background so repeated sign-ins do not accumulate zombies.
    let _ = std::thread::Builder::new()
        .name("hermes browser wait".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_pair_and_state_are_url_safe_and_s256_bound() {
        let pair = generate_pkce_pair().expect("pkce");
        assert_eq!(pair.method, "S256");
        assert!((43..=128).contains(&pair.verifier.len()));
        assert!(!pair.verifier.contains(['=', '+', '/']));
        assert_eq!(
            pair.challenge,
            base64url(digest(&SHA256, pair.verifier.as_bytes()).as_ref())
        );
        let state = generate_state().expect("state");
        assert!(state.len() >= 32);
        let other = generate_state().expect("state");
        assert_ne!(state, other);
    }

    #[test]
    fn authorize_and_token_urls_keep_the_gateway_prefix_and_encode_params() {
        let authorize = build_native_authorize_url(
            "https://gateway.example/hermes/",
            &NativeAuthorizeParams {
                challenge: "challenge-x",
                redirect_uri: "http://127.0.0.1:4567/callback",
                state: "state-y",
                provider: Some("nous portal"),
            },
        )
        .expect("authorize url");
        assert!(authorize.starts_with("https://gateway.example/hermes/auth/native/authorize?"));
        let parsed = Url::parse(&authorize).unwrap();
        let pairs: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            pairs.get("code_challenge").map(String::as_str),
            Some("challenge-x")
        );
        assert_eq!(
            pairs.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            pairs.get("redirect_uri").map(String::as_str),
            Some("http://127.0.0.1:4567/callback")
        );
        assert_eq!(pairs.get("state").map(String::as_str), Some("state-y"));
        assert_eq!(
            pairs.get("provider").map(String::as_str),
            Some("nous portal")
        );

        let without_provider = build_native_authorize_url(
            "http://127.0.0.1:9119",
            &NativeAuthorizeParams {
                challenge: "c",
                redirect_uri: "http://127.0.0.1:1/callback",
                state: "s",
                provider: None,
            },
        )
        .unwrap();
        assert!(!without_provider.contains("provider="));
        assert_eq!(
            native_token_url("https://gateway.example/hermes").unwrap(),
            "https://gateway.example/hermes/auth/native/token"
        );
        assert_eq!(
            native_refresh_url("https://gateway.example/hermes/").unwrap(),
            "https://gateway.example/hermes/auth/native/refresh"
        );
    }

    #[test]
    fn loopback_callback_validates_state_for_code_and_error_redirects() {
        assert_eq!(
            parse_loopback_callback("/callback?code=abc&state=good", "good").unwrap(),
            "abc"
        );
        assert_eq!(
            parse_loopback_callback("http://127.0.0.1:9/callback?code=abc&state=good", "good")
                .unwrap(),
            "abc"
        );
        assert_eq!(
            parse_loopback_callback(
                "/callback?state=good&error=access_denied&error_description=no",
                "good"
            ),
            Err(LoopbackError::Cancelled("access_denied: no".to_owned()))
        );
        assert!(matches!(
            parse_loopback_callback("/callback?state=good&error=server_error", "good"),
            Err(LoopbackError::Rejected(message)) if message.contains("server_error")
        ));
        assert_eq!(
            parse_loopback_callback("/callback?code=abc&state=bad", "good"),
            Err(LoopbackError::StateMismatch)
        );
        assert_eq!(
            parse_loopback_callback("/callback?state=good&error=access_denied", "bad"),
            Err(LoopbackError::StateMismatch)
        );
        assert_eq!(
            parse_loopback_callback("/callback?state=good", "good"),
            Err(LoopbackError::MissingCode)
        );
        assert_eq!(
            parse_loopback_callback("/callback?code=abc", "good"),
            Err(LoopbackError::StateMismatch)
        );
    }

    #[test]
    fn cloud_auth_regions_resolve_gateway_and_portal_endpoints() {
        assert_eq!(
            CloudAuthRegion::parse("portal"),
            CloudAuthRegion::NousPortal
        );
        assert_eq!(CloudAuthRegion::parse("unknown"), CloudAuthRegion::Gateway);
        assert_eq!(
            CloudAuthRegion::NousPortal.base_url("https://gateway.example/hermes"),
            NOUS_PORTAL_BASE_URL
        );
        assert_eq!(
            CloudAuthRegion::Gateway.base_url("https://gateway.example/hermes/"),
            "https://gateway.example/hermes"
        );
        assert_eq!(
            CloudAuthRegion::NousPortal.client_id("nous"),
            DEFAULT_DEVICE_CLIENT_ID
        );
        assert_eq!(CloudAuthRegion::Gateway.client_id("nous"), "nous");
        assert_eq!(
            CloudAuthRegion::Gateway.client_id("  "),
            DEFAULT_DEVICE_CLIENT_ID
        );
    }

    #[test]
    fn token_response_accepts_snake_and_camel_case_and_requires_access_token() {
        let snake = parse_token_response(
            &json!({
                "access_token": "at-1",
                "refresh_token": "rt-1",
                "expires_at": 1234.5,
                "provider": "nous",
                "user_id": "u1",
                "login_id": "body-login"
            }),
            Some("header-login"),
        )
        .unwrap();
        assert_eq!(snake.access_token, "at-1");
        assert_eq!(snake.refresh_token, "rt-1");
        assert_eq!(snake.expires_at, 1234.5);
        assert_eq!(snake.provider, "nous");
        assert_eq!(snake.user_id, "u1");
        assert_eq!(snake.login_id, "header-login");
        let debug = format!("{snake:?}");
        assert!(!debug.contains("at-1"));
        assert!(!debug.contains("rt-1"));

        let camel = parse_token_response(
            &json!({
                "accessToken": "at-2",
                "refreshToken": "rt-2",
                "expiresAt": 99,
                "provider": "portal",
                "userId": "u2",
                "login_id": "body-login"
            }),
            None,
        )
        .unwrap();
        assert_eq!(camel.access_token, "at-2");
        assert_eq!(camel.refresh_token, "rt-2");
        assert_eq!(camel.expires_at, 99.0);
        assert_eq!(camel.user_id, "u2");
        assert_eq!(camel.login_id, "body-login");

        assert!(parse_token_response(&json!({"refresh_token": "r"}), None).is_err());
        assert!(parse_token_response(&json!({"access_token": ""}), None).is_err());
    }
}
