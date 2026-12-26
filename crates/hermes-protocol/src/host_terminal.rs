//! Target and one-use ticket for the gateway's host terminal (`WS /api/host-terminal`).
//!
//! This module only resolves *where* to dial and *with which ticket*. Frames, replay, reconnect
//! and the emulator live in later modules. There is deliberately no fallback to a local PTY or to
//! `shell.exec`: when the connection cannot open a host terminal, the caller gets a stable
//! [`HostTerminalError`] instead.
//!
//! Secrets: the ticket is only ever returned in [`HostTerminalDial::protocols`] (the WebSocket
//! subprotocol list). It never enters the URL, and `Debug` output of every type here omits it.
//! Remote tokens are sent only as a header on the ticket request, never in the terminal URL.
//!
//! Blocking: minting a ticket is a blocking HTTP call. Callers must run [`host_terminal_dial`]
//! off the UI thread.

use std::collections::BTreeMap;
use std::fmt;

use url::Url;

use crate::attach::{Endpoint, normalize_remote_headers, redact_url};
use crate::auth::{http_base, mint_remote_host_terminal_ticket};
use crate::error::ProtocolError;
use crate::registry::ConnectionRoute;

/// Path of the host terminal WebSocket, relative to the gateway base (reverse-proxy prefixes
/// are preserved in front of it).
pub const HOST_TERMINAL_PATH: &str = "/api/host-terminal";
/// Socket name the one-use ticket must be minted for.
pub const HOST_TERMINAL_SOCKET: &str = "host-terminal";
/// Base WebSocket subprotocol sent with every host terminal dial.
pub const HOST_TERMINAL_SUBPROTOCOL: &str = "hermes-gateway-v1";
/// Prefix of the ticket subprotocol (`hermes-gateway-ticket.<ticket>`).
pub const HOST_TERMINAL_TICKET_PROTOCOL_PREFIX: &str = "hermes-gateway-ticket.";

const MAX_DIMENSION: u16 = 1000;
const MAX_TERMINAL_ID_LEN: usize = 256;

/// Stable, secret-free reasons a host terminal cannot be opened from this connection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostTerminalError {
    /// The gateway (or this connection kind) does not offer a host terminal: an older gateway,
    /// a surface without `host_terminal`, or a local attach with no native ticket path yet.
    #[error("This gateway does not offer a host terminal.")]
    Unsupported,
    /// Sign-in is missing, expired or was rejected. Sign in again, then retry.
    #[error("Sign in to the gateway again to open the host terminal.")]
    SignIn,
    /// The gateway is briefly unavailable (429, 408, 5xx). Retrying later may work.
    #[error("The gateway is busy; try the host terminal again shortly.")]
    Retryable,
    /// The gateway refused the ticket request with this HTTP status (no response body kept).
    #[error("The gateway refused the host terminal (HTTP {0}).")]
    Refused(u16),
    /// The network request failed before a response arrived.
    #[error("Could not reach the gateway for the host terminal.")]
    Transport,
    /// The ticket response was missing or unreadable.
    #[error("The gateway sent an invalid host terminal ticket.")]
    Protocol,
    /// A profile was named but is empty.
    #[error("No profile is selected for the host terminal.")]
    NoProfile,
    /// A request field is out of range or malformed. The message is a fixed, safe description.
    #[error("Host terminal request is invalid: {0}.")]
    Config(&'static str),
}

impl From<HostTerminalError> for ProtocolError {
    fn from(error: HostTerminalError) -> Self {
        ProtocolError::HostTerminal(error)
    }
}

/// What to ask the host terminal for. Built by the caller; validated before any network call.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct HostTerminalOptions {
    pub cols: u16,
    pub rows: u16,
    /// Starting directory for a new shell. Blank values are dropped.
    pub cwd: Option<String>,
    /// Profile the shell is bound to, where the gateway supports it.
    pub profile: Option<String>,
    /// Existing terminal id to resume (`attach=<terminalId>`). Only meaningful with `close` or
    /// a reconnect; it is never logged.
    pub attach: Option<String>,
    /// Ask the gateway to close the attached terminal (`action=close`). Requires `attach`.
    pub close: bool,
}

impl fmt::Debug for HostTerminalOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The terminal id and directory can identify a session or a user's path: report presence.
        f.debug_struct("HostTerminalOptions")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("cwd", &self.cwd.as_ref().map(|_| "<set>"))
            .field("profile", &self.profile.as_ref().map(|_| "<set>"))
            .field("attach", &self.attach.as_ref().map(|_| "<set>"))
            .field("close", &self.close)
            .finish()
    }
}

impl HostTerminalOptions {
    /// Checks the request before it is turned into a URL.
    pub fn validate(&self) -> Result<(), HostTerminalError> {
        if self.cols == 0
            || self.rows == 0
            || self.cols > MAX_DIMENSION
            || self.rows > MAX_DIMENSION
        {
            return Err(HostTerminalError::Config("terminal size is out of range"));
        }
        if let Some(profile) = &self.profile
            && profile.trim().is_empty()
        {
            return Err(HostTerminalError::NoProfile);
        }
        if let Some(attach) = &self.attach {
            let trimmed = attach.trim();
            if trimmed.is_empty()
                || trimmed.len() > MAX_TERMINAL_ID_LEN
                || trimmed.chars().any(char::is_control)
            {
                return Err(HostTerminalError::Config("terminal id is invalid"));
            }
        }
        if self.close
            && self
                .attach
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(HostTerminalError::Config("closing needs a terminal id"));
        }
        Ok(())
    }
}

/// A resolved WebSocket dial: URL without any secret, the subprotocol list carrying the one-use
/// ticket, and the validated extra headers. Mint a new one for every dial; never reuse.
#[derive(Clone)]
pub struct HostTerminalDial {
    url: String,
    protocols: Vec<String>,
    headers: BTreeMap<String, String>,
    display_host: String,
}

impl HostTerminalDial {
    pub fn new(
        url: String,
        ticket: &str,
        headers: BTreeMap<String, String>,
        display_host: String,
    ) -> Self {
        Self {
            url,
            protocols: vec![
                HOST_TERMINAL_SUBPROTOCOL.to_owned(),
                format!("{HOST_TERMINAL_TICKET_PROTOCOL_PREFIX}{ticket}"),
            ],
            headers,
            display_host,
        }
    }

    /// WebSocket URL with terminal parameters only (no token, no ticket).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Subprotocols to send. The second entry carries the one-use ticket: do not log it.
    pub fn protocols(&self) -> &[String] {
        &self.protocols
    }

    /// Extra request headers (proxy and access headers) for the WebSocket handshake.
    pub fn headers(&self) -> &BTreeMap<String, String> {
        &self.headers
    }

    /// Host name for messages; never includes a path, query or credentials.
    pub fn display_host(&self) -> &str {
        &self.display_host
    }
}

impl fmt::Debug for HostTerminalDial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostTerminalDial")
            .field("url", &redact_url(&self.url))
            .field(
                "protocols",
                &format_args!("<{} entries>", self.protocols.len()),
            )
            .field("headers", &format_args!("<{} headers>", self.headers.len()))
            .field("display_host", &self.display_host)
            .finish()
    }
}

/// Builds the terminal WebSocket URL from a gateway http(s)/ws(s) URL. Keeps reverse-proxy path
/// prefixes and unrelated query parameters, drops `token` and `ticket`, and adds the terminal
/// parameters.
pub fn host_terminal_ws_url(
    gateway_url: &str,
    options: &HostTerminalOptions,
) -> Result<String, ProtocolError> {
    options.validate()?;
    let mut parsed = Url::parse(gateway_url.trim())
        .map_err(|_| HostTerminalError::Config("gateway URL is not valid"))?;
    let scheme = match parsed.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        _ => return Err(HostTerminalError::Config("gateway URL must be http(s) or ws(s)").into()),
    };
    parsed
        .set_scheme(scheme)
        .map_err(|_| HostTerminalError::Config("gateway URL cannot use this scheme"))?;
    parsed.set_fragment(None);

    let path = parsed.path().trim_end_matches('/').to_owned();
    let prefix = path
        .strip_suffix("/api/ws")
        .unwrap_or(&path)
        .trim_end_matches('/')
        .to_owned();
    parsed.set_path(&format!("{prefix}{HOST_TERMINAL_PATH}"));

    let kept: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(key, _)| key != "token" && key != "ticket")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    {
        let mut query = parsed.query_pairs_mut();
        query.clear();
        for (key, value) in &kept {
            query.append_pair(key, value);
        }
        query.append_pair("cols", &options.cols.to_string());
        query.append_pair("rows", &options.rows.to_string());
        if let Some(cwd) = options
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            query.append_pair("cwd", cwd);
        }
        if let Some(profile) = options.profile.as_deref().map(str::trim) {
            query.append_pair("profile", profile);
        }
        if let Some(attach) = options.attach.as_deref().map(str::trim) {
            query.append_pair("attach", attach);
        }
        if options.close {
            query.append_pair("action", "close");
        }
    }
    Ok(parsed.to_string())
}

/// The gateway base for REST calls: the given URL without its query, fragment or a trailing
/// `/api/ws` endpoint. Reverse-proxy prefixes stay in place.
fn gateway_base(raw: &str) -> String {
    let without_query = raw
        .split(['?', '#'])
        .next()
        .unwrap_or(raw)
        .trim_end_matches('/');
    without_query
        .strip_suffix("/api/ws")
        .unwrap_or(without_query)
        .trim_end_matches('/')
        .to_owned()
}

/// Resolves the host terminal dial for one connection endpoint, minting a fresh one-use ticket.
///
/// * `LocalAttach`: [`HostTerminalError::Unsupported`]. The gateway does not offer a native
///   `host-terminal` ticket yet, and this never reads a loopback token or the `interactive`
///   ticket (neither opens `host-terminal`).
/// * `RemoteSignIn`: the retained cookie session mints the ticket, re-signing in once if needed.
/// * `Remote`: the route token is sent as `X-Hermes-Session-Token` on the ticket request only.
pub fn host_terminal_dial(
    endpoint: &Endpoint,
    options: &HostTerminalOptions,
) -> Result<HostTerminalDial, ProtocolError> {
    options.validate()?;
    match endpoint {
        Endpoint::LocalAttach { .. } => Err(HostTerminalError::Unsupported.into()),
        Endpoint::RemoteSignIn { session } => {
            let url = host_terminal_ws_url(session.base_url(), options)?;
            let ticket = session.host_terminal_ticket()?;
            Ok(HostTerminalDial::new(
                url,
                &ticket,
                session.custom_headers(),
                session.display_host().to_owned(),
            ))
        }
        Endpoint::Remote {
            url,
            token,
            headers,
        } => {
            let headers = normalize_remote_headers(
                headers
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone())),
            )?;
            let terminal_url = host_terminal_ws_url(url, options)?;
            let (_, _, display_host) = http_base(url)?;
            let ticket = mint_remote_host_terminal_ticket(
                &gateway_base(url),
                token.as_deref(),
                headers.clone(),
            )?;
            Ok(HostTerminalDial::new(
                terminal_url,
                &ticket,
                headers,
                display_host,
            ))
        }
    }
}

impl ConnectionRoute {
    /// Host terminal dial for this profile's connection. See [`host_terminal_dial`].
    pub fn host_terminal_dial(
        &self,
        options: &HostTerminalOptions,
    ) -> Result<HostTerminalDial, ProtocolError> {
        host_terminal_dial(self.endpoint(), options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(cols: u16, rows: u16) -> HostTerminalOptions {
        HostTerminalOptions {
            cols,
            rows,
            ..HostTerminalOptions::default()
        }
    }

    #[test]
    fn host_terminal_url_keeps_the_proxy_prefix_and_drops_token_and_ticket() {
        let url = host_terminal_ws_url(
            "https://hermes.example/hermes/api/ws?token=sekret&ticket=one&edge=1",
            &opts(80, 24),
        )
        .unwrap();
        assert_eq!(
            url,
            "wss://hermes.example/hermes/api/host-terminal?edge=1&cols=80&rows=24"
        );
        assert!(!url.contains("sekret"));
        assert!(!url.contains("one"));
    }

    #[test]
    fn host_terminal_url_from_a_bare_http_origin_uses_ws_and_the_terminal_path() {
        let url = host_terminal_ws_url("http://127.0.0.1:9119", &opts(100, 30)).unwrap();
        assert_eq!(
            url,
            "ws://127.0.0.1:9119/api/host-terminal?cols=100&rows=30"
        );
    }

    #[test]
    fn host_terminal_url_carries_cwd_profile_attach_and_close_action() {
        let options = HostTerminalOptions {
            cols: 80,
            rows: 24,
            cwd: Some(" /work ".to_owned()),
            profile: Some("default".to_owned()),
            attach: Some("term-7".to_owned()),
            close: true,
        };
        let url = host_terminal_ws_url("https://h.example", &options).unwrap();
        assert!(url.contains("cwd=%2Fwork"), "{url}");
        assert!(url.contains("profile=default"), "{url}");
        assert!(url.contains("attach=term-7"), "{url}");
        assert!(url.ends_with("action=close"), "{url}");
    }

    #[test]
    fn host_terminal_options_reject_bad_size_empty_profile_and_unsafe_ids() {
        assert_eq!(
            opts(0, 24).validate(),
            Err(HostTerminalError::Config("terminal size is out of range"))
        );
        assert_eq!(
            opts(2000, 24).validate(),
            Err(HostTerminalError::Config("terminal size is out of range"))
        );
        let blank_profile = HostTerminalOptions {
            profile: Some("  ".to_owned()),
            ..opts(80, 24)
        };
        assert_eq!(blank_profile.validate(), Err(HostTerminalError::NoProfile));
        let control_id = HostTerminalOptions {
            attach: Some("a\nb".to_owned()),
            ..opts(80, 24)
        };
        assert!(control_id.validate().is_err());
        let close_without_id = HostTerminalOptions {
            close: true,
            ..opts(80, 24)
        };
        assert_eq!(
            close_without_id.validate(),
            Err(HostTerminalError::Config("closing needs a terminal id"))
        );
    }

    #[test]
    fn host_terminal_local_attach_is_unsupported_and_never_mints() {
        let endpoint = Endpoint::LocalAttach { hermes_bin: None };
        assert_eq!(
            host_terminal_dial(&endpoint, &opts(80, 24))
                .unwrap_err()
                .to_string(),
            HostTerminalError::Unsupported.to_string()
        );
    }

    #[test]
    fn host_terminal_dial_debug_never_shows_the_ticket_or_query() {
        let dial = HostTerminalDial::new(
            "wss://h.example/api/host-terminal?cols=80&rows=24&token=sekret".to_owned(),
            "ticket-secret-123",
            BTreeMap::from([("CF-Access".to_owned(), "hdr-secret".to_owned())]),
            "h.example".to_owned(),
        );
        let debug = format!("{dial:?}");
        assert!(!debug.contains("ticket-secret-123"), "{debug}");
        assert!(!debug.contains("sekret"), "{debug}");
        assert!(!debug.contains("hdr-secret"), "{debug}");
        assert!(!debug.contains("cols="), "{debug}");
        assert_eq!(dial.protocols()[0], HOST_TERMINAL_SUBPROTOCOL);
        assert_eq!(
            dial.protocols()[1],
            "hermes-gateway-ticket.ticket-secret-123"
        );
        assert!(!dial.url().contains("ticket-secret-123"));
    }

    #[test]
    fn host_terminal_errors_are_safe_to_display() {
        for error in [
            HostTerminalError::Unsupported,
            HostTerminalError::SignIn,
            HostTerminalError::Retryable,
            HostTerminalError::Refused(403),
            HostTerminalError::Transport,
            HostTerminalError::Protocol,
            HostTerminalError::NoProfile,
            HostTerminalError::Config("terminal id is invalid"),
        ] {
            let text = error.to_string();
            assert!(!text.is_empty());
            assert!(!text.contains("://"), "{text}");
            assert!(!text.contains("token"), "{text}");
        }
    }
}
