use serde_json::Value;
use thiserror::Error;

/// Errors surfaced by endpoint resolution, the gateway transport and JSON-RPC calls.
#[derive(Debug, Clone, Error)]
pub enum ProtocolError {
    #[error("bad configuration: {0}")]
    Config(String),
    #[error("could not run `{command}`: {message}")]
    AttachSpawn { command: String, message: String },
    #[error("`{command}` failed: {message}")]
    AttachFailed { command: String, message: String },
    #[error("Hermes gateway is not ready ({state}): {detail}")]
    AttachNotReady { state: String, detail: String },
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    Rejected(String),
    /// Guarded model selection: nothing was written until the client resends with this one-time
    /// confirmation token.
    #[error("{message}")]
    ConfirmationRequired { message: String, token: String },
    #[error("gateway handshake failed: {0}")]
    Handshake(String),
    #[error("gateway handshake timed out")]
    HandshakeTimeout,
    #[error("gateway transport failed: {0}")]
    Transport(String),
    #[error("gateway connection is closed: {0}")]
    Disconnected(String),
    #[error("gateway request timed out")]
    Timeout,
    #[error("gateway RPC error {code}: {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    #[error("invalid gateway frame: {0}")]
    InvalidFrame(String),
    /// Host terminal (`WS /api/host-terminal`) target or ticket could not be resolved.
    #[error("{0}")]
    HostTerminal(crate::host_terminal::HostTerminalError),
}

impl ProtocolError {
    pub fn rpc(code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self::Rpc {
            code,
            message: message.into(),
            data,
        }
    }

    /// True when a gateway does not implement the JSON-RPC method (older gateway feature
    /// detection, e.g. optional command/completion methods).
    pub fn is_method_not_found(&self) -> bool {
        matches!(self, Self::Rpc { code: -32601, .. })
    }

    /// Structured refusal reason from a session/session-route RPC error (`not_found`,
    /// `permission_denied`, `profile_mismatch`, ...). Falls back to the raw message.
    pub fn gateway_refusal(&self) -> Option<&str> {
        if let Self::Rpc { message, data, .. } = self {
            Some(
                data.as_ref()
                    .and_then(|value| value.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or(message.as_str()),
            )
        } else {
            None
        }
    }

    /// Human-friendly message for common session refusal reasons.
    pub fn friendly_refusal_message(&self) -> Option<&'static str> {
        match self.gateway_refusal()? {
            "not_found" => Some("That conversation is no longer available on the gateway."),
            "permission_denied" => {
                Some("The gateway denied access to that conversation for this profile.")
            }
            "profile_mismatch" => Some(
                "That conversation belongs to a different profile; switch profiles and try again.",
            ),
            "session_busy" => Some("The conversation is busy; finish the current turn first."),
            _ => None,
        }
    }

    /// True when the gateway reports that session search is unavailable (the RPC method is not
    /// implemented, or the REST `/api/sessions/search` route returns 404/405/501). Callers fall
    /// back to filtering the locally loaded session list.
    pub fn is_session_search_unavailable(&self) -> bool {
        match self {
            Self::Rpc { code: -32601, .. } => true,
            Self::Rejected(message) => {
                message.contains("does not provide session search")
                    || message.contains("HTTP 404")
                    || message.contains("HTTP 405")
                    || message.contains("HTTP 501")
            }
            _ => false,
        }
    }

    /// Whether retrying the same logical request could succeed.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::Transport(_) | Self::Disconnected(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_search_unavailability_covers_rpc_and_rest_routes() {
        assert!(
            ProtocolError::rpc(-32601, "Method not found", None).is_session_search_unavailable()
        );
        assert!(
            ProtocolError::Rejected(
                "This gateway does not provide session search (HTTP 404): nope".to_owned()
            )
            .is_session_search_unavailable()
        );
        assert!(
            ProtocolError::Rejected("Gateway refused the request (HTTP 405): nope".to_owned())
                .is_session_search_unavailable()
        );
        assert!(
            ProtocolError::Rejected("Gateway refused the request (HTTP 501): nope".to_owned())
                .is_session_search_unavailable()
        );
        assert!(
            !ProtocolError::Rejected("Gateway refused the request (HTTP 400)".to_owned())
                .is_session_search_unavailable()
        );
        assert!(!ProtocolError::Transport("temporary".to_owned()).is_session_search_unavailable());
    }

    #[test]
    fn session_refusals_map_to_friendly_messages_and_keep_fallback() {
        let not_found = ProtocolError::rpc(-32000, "not_found", None);
        assert_eq!(not_found.gateway_refusal(), Some("not_found"));
        assert_eq!(
            not_found.friendly_refusal_message(),
            Some("That conversation is no longer available on the gateway.")
        );
        let denied = ProtocolError::rpc(
            -32003,
            "refused",
            Some(json!({"reason": "permission_denied"})),
        );
        assert_eq!(
            denied.friendly_refusal_message(),
            Some("The gateway denied access to that conversation for this profile.")
        );
        let mismatch = ProtocolError::rpc(
            -32004,
            "refused",
            Some(json!({"reason": "profile_mismatch"})),
        );
        assert_eq!(
            mismatch.friendly_refusal_message(),
            Some(
                "That conversation belongs to a different profile; switch profiles and try again."
            )
        );
        let other = ProtocolError::rpc(-32000, "mystery", None);
        assert_eq!(other.friendly_refusal_message(), None);
        assert_eq!(ProtocolError::Timeout.friendly_refusal_message(), None);
    }
}
