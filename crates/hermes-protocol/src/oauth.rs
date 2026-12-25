//! RFC 8252 native-app OAuth helpers for a Hermes gateway: PKCE, state, loopback callback,
//! token exchange/refresh and the `/auth/native/*` URLs. Tokens stay in memory; this module
//! never writes them to disk or logs them.

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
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

fn endpoint_url(base_url: &str, suffix: &str) -> Result<Url, ProtocolError> {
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

fn post_native_tokens(
    url: &str,
    body: Value,
    action: &str,
    headers: impl IntoIterator<Item = (String, String)>,
) -> Result<OAuthTokens, ProtocolError> {
    let headers = normalize_remote_headers(headers)?;
    let mut default_headers = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| ProtocolError::Config(format!("invalid request header `{name}`")))?;
        let mut header_value = reqwest::header::HeaderValue::from_str(&value).map_err(|_| {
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
    let client = builder.build().map_err(|error| {
        ProtocolError::Transport(format!("Could not initialize the HTTP client: {error}"))
    })?;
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
