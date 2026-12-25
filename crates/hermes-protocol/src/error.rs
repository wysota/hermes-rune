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

    /// Whether retrying the same logical request could succeed.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::Transport(_) | Self::Disconnected(_)
        )
    }
}
