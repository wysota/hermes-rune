//! Hermes gateway protocol client, endpoint discovery and transcript reduction.
//!
//! This crate contains no UI code. It speaks the gateway's JSON-RPC-over-WebSocket protocol,
//! resolves local attach tickets and remote endpoints, and reduces gateway events/history into a
//! plain timeline that the Rune app renders.

#![forbid(unsafe_code)]

pub mod attach;
pub mod auth;
pub mod client;
pub mod error;
pub mod hermes_config;
pub mod model;
pub mod requests;
pub mod timeline;

pub use attach::{
    Endpoint, GatewayTarget, attach_local, redact_url, resolve_remote, resolve_target,
};
pub use auth::{
    AuthProvider, RemoteAuthInfo, RemoteSession, base64_data_url, decode_data_url, encode_base64,
    http_base, import_hermes_session, import_session_from_cookie_db, list_remote_sessions,
    probe_remote_auth, read_gateway_media, sign_in_remote, sign_in_remote_with_provider,
};
pub use client::{Connection, DEFAULT_REQUEST_TIMEOUT, GatewayClient, Notice};
pub use error::ProtocolError;
pub use hermes_config::{
    HermesLaunchTarget, default_registry_path, load_hermes_launch_target, load_launch_target_from,
};
pub use model::{
    ApprovalRequest, AttachInfo, AttachedImageResult, CapabilitiesResult, ClientIdentity,
    ConfigSetReceipt, FileAttachResult, GatewayEvent, ModelCapabilities, ModelMutationReceipt,
    ModelOptionsResult, ModelProvider, PaginatedSessions, ProjectsTreeResult, PromptSubmitResult,
    SessionCorrectionResult, SessionCreateResult, SessionHistoryResult, SessionInfoLite,
    SessionResumeResult, SessionRow, TranscriptMessage, count_tree_sessions,
    flatten_project_sessions,
};
pub use requests::{
    approval_respond_params, clarify_skip_params, create_session_params,
    create_session_params_with_model, create_session_params_with_selection, fast_config_set_params,
    file_attach_data_url_params, fresh_id, image_attach_bytes_params, interrupt_params,
    model_mutate_params, model_options_params, reasoning_mutate_params, reattach_session_params,
    resume_session_params, rewind_mutate_params, steer_params, submit_prompt_params,
};
pub use timeline::{Entry, EntryRole, EntryStatus, Timeline};
