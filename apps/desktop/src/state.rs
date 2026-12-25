//! UI-thread state and the bridge to the background gateway client.
//!
//! Every blocking RPC runs on a `rune::task::spawn` worker and lands back through
//! `AppHandle::update`. State is only mutated on the UI thread.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hermes_protocol::requests::{
    approval_respond_params, approval_respond_params_with_include, approval_server_answer,
    archive_mutate_params, branch_mutate_params, branch_mutate_params_with_through,
    clarify_lock_params, clarify_respond_params, clarify_skip_params, command_dispatch_params,
    commands_catalog_params, complete_path_params, complete_slash_params, compress_mutate_params,
    create_session_params_with_selection, delete_mutate_params, events_since_params,
    fast_config_set_params, file_attach_data_url_params, fresh_id, image_attach_bytes_params,
    interrupt_params, model_mutate_confirm_params, model_mutate_params, model_options_params,
    profile_bot_meta_params, profile_clear_asset_params, profile_create_params,
    profile_describe_params, profile_description_params, profile_get_asset_params,
    profile_mcp_servers_params, profile_model_params, profile_set_asset_params,
    profile_skills_params, profile_soul_params, profile_toolsets_params, profiles_list_params,
    prompt_cancel_params, prompt_history_list_params, prompt_receipt_params,
    prompt_recheck_detached_hold_params, prompt_replace_queued_params,
    prompt_resolve_unknown_params, prompt_resume_queue_params, reasoning_mutate_params,
    reattach_session_params, rename_mutate_params, resume_session_params, rewind_mutate_params,
    rollback_diff_params, rollback_list_params, rollback_restore_params,
    rollback_session_diff_params, session_account_usage_params, session_activate_params,
    session_active_list_params, session_context_breakdown_params, session_control_params,
    session_control_read_params, session_delete_params, session_detach_params,
    session_export_params, session_info_params, session_list_params, session_search_params,
    session_stats_params, session_usage_params, session_workspace_move_params,
    show_reasoning_config_set_params, slash_exec_params, steer_params, subagent_interrupt_params,
    subagent_list_params, subagent_steer_params, subagent_tail_params, submit_prompt_params,
    submit_prompt_params_with_attachments,
};
use hermes_protocol::{
    AdmissionStatus, ApprovalRequest, AttachedImageResult, AuthProvider, ClarifyPrompt,
    ClarifyQuestion, ClientIdentity, CloudAuthRegion, CommandsCatalogResult, CompleteSlashResult,
    CompletionItem, CompletionItemsResult, ConfigFieldSchema, ConfigSchemaResponse,
    ConfigSetReceipt, ConnectionRegistry, ConnectionRoute, ContextBreakdownResult,
    DEFAULT_LOGIN_TIMEOUT, DetachedHold, Endpoint, Entry, FileAttachResult, GatewayClient,
    GatewayEvent, LoopbackError, McpServerEntry, ModelCapabilities, ModelMutationReceipt,
    ModelOptionsResult, ModelProvider, Notice, OpenRequestEntry, OperationalModule,
    PaginatedSessions, ProfileModelPin, ProfileRow, ProfilesConfigureResult, ProfilesCreateResult,
    ProfilesDescribeResult, ProfilesGetAssetResult, ProfilesListResult, ProfilesSetAssetResult,
    PromptHistoryListResult, PromptReceiptResult, PromptRecheckDetachedHoldResult,
    PromptSubmitResult, ProtocolError, RemoteAuthInfo, RollbackCheckpoint, RollbackDiffResult,
    RollbackListResult, RollbackRestoreResult, RollbackSessionDiffResult, RoutedNotice,
    ServerRequestCard, SessionAccountUsage, SessionActiveItem, SessionActiveListResult,
    SessionCompressResult, SessionControlReadResult, SessionControlResult, SessionControlSnapshot,
    SessionCorrectionResult, SessionCreateResult, SessionEventsSinceResult, SessionExportResult,
    SessionInfoLite, SessionInfoResult, SessionListResult, SessionMessagesResult,
    SessionResumeResult, SessionRow, SessionSearchHit, SessionSearchResult, SessionStats,
    SessionUsageResult, SessionWorkspaceMoveResult, SkillEntry, SlashExecResult,
    SubagentInterruptResult, SubagentListResult, SubagentSteerResult, SubagentTailResult,
    SupervisionPolicy, Timeline, ToolsetEntry, base64_data_url, decode_data_url, encode_base64,
    encode_path_segment, flatten_project_sessions, import_hermes_session_with_headers,
    is_supported_server_request, normalize_remote_headers, oauth_session_from_tokens_with_headers,
    probe_remote_auth_with_headers, read_gateway_media_for, request_operation, resolve_target,
    sign_in_remote_with_provider_with_headers, start_native_login,
};
use rune::{AppHandle, TextEdit};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::keybindings::KeybindingAction;
use crate::preferences::{ChatWidth, ToolActionPreview};

/// How long a newly arrived live action stays visibly previewed after its group is collapsed.
pub const TOOL_ACTION_PREVIEW_SECS: f64 = 4.0;

/// Placeholder shown instead of connection header values in Settings; unchanged masked lines
/// keep their in-memory value on Apply.
const HEADER_VALUE_MASK: &str = "••••";

/// Browser-style UI zoom ladder for Ctrl+= / Ctrl++ / Ctrl+- / Ctrl+0.
pub const ZOOM_LEVELS: [f32; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];

/// Most recent transcript entries rendered synchronously so a long chat paints immediately;
/// older entries follow in scheduled chunks.
const TRANSCRIPT_RENDER_TAIL_ENTRIES: usize = 16;
const TRANSCRIPT_RENDER_CHUNK_ENTRIES: usize = 12;
const TRANSCRIPT_RENDER_CHUNK_DELAY_MS: u64 = 16;

/// Left sidebar resize bounds in logical points (matches Rune's sidebar pane range).
pub const SIDEBAR_DEFAULT_WIDTH: f32 = 272.0;
pub const SIDEBAR_MIN_WIDTH: f32 = 200.0;
pub const SIDEBAR_MAX_WIDTH: f32 = 480.0;
/// Right sidebar resize bounds in logical points. The view also limits the width so the main
/// chat column keeps at least `MIN_MAIN_CHAT_WIDTH`; there is no small fixed upper bound here.
pub const RIGHT_SIDEBAR_DEFAULT_WIDTH: f32 = 320.0;
pub const RIGHT_SIDEBAR_MIN_WIDTH: f32 = 240.0;
pub const MIN_MAIN_CHAT_WIDTH: f32 = 400.0;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolActionPreviewState {
    pub entry_id: String,
    pub group_key: String,
    pub expires_at: f64,
    seq: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct StreamRevealState {
    visible_lines: usize,
    target_lines: usize,
    scheduled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Connecting,
    SignInRequired,
    Ready,
    Disconnected,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::SignInRequired => "Sign in required",
            Self::Ready => "Connected",
            Self::Disconnected => "Disconnected",
        }
    }
}

#[derive(Debug, Clone)]
pub enum ApprovalReply {
    /// Fixture card; answering only updates local state.
    Demo,
    /// Legacy gateway: a server→client JSON-RPC request that this client answers directly.
    ServerRequest(Value),
    /// Canonical gateway: an `approval.request` event answered with the `approval.respond` RPC
    /// using the prompt id and execution generation the owner fenced it on.
    Canonical {
        prompt_id: String,
        execution_generation: i64,
    },
}

#[derive(Debug, Clone)]
pub struct PendingApproval {
    pub reply: ApprovalReply,
    pub request: ApprovalRequest,
    /// 1-based jobs of a batched schedule card the user currently keeps checked. Starts with every
    /// job selected; `include` sends them in card order.
    pub selected_jobs: Vec<i64>,
}

impl PendingApproval {
    pub fn new(reply: ApprovalReply, request: ApprovalRequest) -> Self {
        let selected_jobs = request.batched_jobs().iter().map(|job| job.index).collect();
        Self {
            reply,
            request,
            selected_jobs,
        }
    }

    pub fn toggle_job(&mut self, index: i64) {
        if !self
            .request
            .batched_jobs()
            .iter()
            .any(|job| job.index == index)
        {
            return;
        }
        if let Some(position) = self.selected_jobs.iter().position(|item| *item == index) {
            self.selected_jobs.remove(position);
        } else {
            self.selected_jobs.push(index);
            self.selected_jobs.sort_unstable();
        }
    }

    pub fn includes_job(&self, index: i64) -> bool {
        self.selected_jobs.contains(&index)
    }

    /// Kept job numbers in card order; `None` when the card is not a batched schedule.
    pub fn include_indices(&self) -> Vec<i64> {
        self.request
            .batched_jobs()
            .into_iter()
            .filter(|job| self.selected_jobs.contains(&job.index))
            .map(|job| job.index)
            .collect()
    }

    /// `include` for an answer: batched allow needs a non-empty selection; deny never carries it.
    pub fn include_for_choice(&self, choice: &str) -> Result<Option<Vec<i64>>, &'static str> {
        if !self.request.is_batched_schedule() || choice == "deny" {
            return Ok(None);
        }
        let include = self.include_indices();
        if include.is_empty() {
            return Err("Select at least one job to allow.");
        }
        Ok(Some(include))
    }
}

/// A non-approval server→client request card (secret/sudo/vault prompt, setup, plugin request,
/// connection confirmation, theme apply). Answered with one JSON-RPC response over the socket
/// that sent the request.
#[derive(Debug, Clone)]
pub struct PendingServerRequest {
    pub id: Value,
    pub method: String,
    pub card: ServerRequestCard,
    /// Session the gateway scoped this request to, when the params name one.
    pub session_id: Option<String>,
}

impl PendingServerRequest {
    pub fn new(id: Value, method: String, params: &Value) -> Self {
        let card = ServerRequestCard::from_params(&method, params);
        let session_id = params
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|session| !session.is_empty())
            .map(str::to_owned);
        Self {
            id,
            method,
            card,
            session_id,
        }
    }
}

/// One pending admission from the canonical queue (`session.resume` `pending`, `session.info`
/// `pending_submissions` / `pending`, or a `prompt.*` receipt).
#[derive(Debug, Clone, PartialEq)]
pub struct QueuedAdmission {
    pub admission_id: String,
    pub input_id: String,
    pub text: String,
    pub status: String,
    pub execution_generation: Option<i64>,
    pub sequence: Option<i64>,
    pub controls: Vec<String>,
    pub steering: bool,
    pub automation: bool,
    pub detached_hold: Option<DetachedHold>,
    pub display_kind: Option<String>,
}

impl QueuedAdmission {
    fn from_status(status: &AdmissionStatus) -> Option<Self> {
        let admission_id = status.admission_id.trim();
        if admission_id.is_empty() || !status.is_pending() {
            return None;
        }
        Some(Self {
            admission_id: admission_id.to_owned(),
            input_id: status.input_id.trim().to_owned(),
            text: status.display_text().to_owned(),
            status: status.status.trim().to_owned(),
            execution_generation: status.execution_generation,
            sequence: status.sequence,
            controls: status
                .controls
                .iter()
                .map(|control| control.trim().to_owned())
                .filter(|control| !control.is_empty())
                .collect(),
            steering: status.steering.unwrap_or(false),
            automation: status.automation.unwrap_or(false),
            detached_hold: status.detached_hold.clone(),
            display_kind: status.display_kind.clone(),
        })
    }

    pub fn is_unknown(&self) -> bool {
        self.status == "unknown"
    }

    pub fn is_visible_in_queue(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "unknown")
    }

    pub fn can_replace(&self) -> bool {
        self.status == "queued"
            && (self.controls.is_empty() || self.controls.iter().any(|c| c == "replace"))
    }
}

fn queue_status_rank(status: &str) -> u8 {
    match status {
        "queued" => 0,
        "started" => 1,
        "unknown" => 2,
        "terminal" => 3,
        _ => 0,
    }
}

/// Ordering fence for queue snapshots: replay epoch and last sequence. Sequences compare only
/// within one epoch; a new epoch is a later owner numbering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueFence {
    pub epoch: String,
    pub sequence: i64,
}

/// Inline editor for one server-queued admission. `submission_id` is minted once and reused on a
/// retry so `prompt.replace_queued` stays idempotent.
#[derive(Debug, Clone)]
pub struct QueueEditState {
    pub admission_id: String,
    pub submission_id: String,
    pub original_text: String,
    pub draft: TextEdit,
}

#[derive(Debug, Clone)]
pub enum ClarifyReply {
    /// Fixture card; answering only updates local state.
    Demo,
    /// Canonical gateway: a `clarify.request` event answered with `clarify.respond` (single
    /// question) or one `clarify.lock` per question (batch).
    Canonical {
        prompt_id: String,
        execution_generation: i64,
        /// Runtime session id that owns this prompt; answers must be sent for this runtime,
        /// never re-read from whatever session happens to be active later.
        runtime: String,
    },
    /// Legacy server→client `clarify` request answered by JSON-RPC result `ClarifyResult`.
    ServerRequest { id: Value },
}

#[derive(Debug, Clone)]
pub struct PendingClarify {
    pub reply: ClarifyReply,
    pub prompt_id: String,
    pub questions: Vec<ClarifyQuestion>,
    /// True when the payload carried a batch `questions[]` array (answered with `clarify.lock`).
    pub batch: bool,
    /// Picked choice or free-text answer keyed by question id.
    pub answers: HashMap<String, String>,
    /// Selected choices of a multi-select question keyed by question id.
    pub selections: HashMap<String, Vec<String>>,
    /// Question ids already locked on the gateway (snapshot `answers` or successful
    /// `clarify.lock` calls), skipped on retry.
    pub locked_qids: HashSet<String>,
    pub error: Option<String>,
}

impl PendingClarify {
    fn new(reply: ClarifyReply, mut request: ClarifyPrompt) -> Self {
        let prompt_id = match &reply {
            ClarifyReply::Demo | ClarifyReply::ServerRequest { .. } => request.prompt_id.clone(),
            ClarifyReply::Canonical { prompt_id, .. } => prompt_id.clone(),
        };
        request.prompt_id = prompt_id.clone();
        let batch = request.is_batch();
        let questions = request.normalized_questions();
        let mut answers = HashMap::new();
        let mut selections = HashMap::new();
        let mut locked_qids = HashSet::new();
        for question in &questions {
            let Some(locked) = request.answers.get(&question.qid) else {
                continue;
            };
            locked_qids.insert(question.qid.clone());
            if question.allows_multiple() {
                let values = serde_json::from_str::<Vec<String>>(locked)
                    .unwrap_or_else(|_| vec![locked.clone()]);
                selections.insert(question.qid.clone(), values);
            } else {
                answers.insert(question.qid.clone(), locked.clone());
            }
        }
        Self {
            reply,
            prompt_id,
            questions,
            batch,
            answers,
            selections,
            locked_qids,
            error: None,
        }
    }

    pub fn draft_key(&self, qid: &str) -> String {
        format!("{}:{qid}", self.prompt_id)
    }

    pub fn is_selected(&self, qid: &str, choice: &str) -> bool {
        let question = self.questions.iter().find(|question| question.qid == qid);
        if question.is_some_and(ClarifyQuestion::allows_multiple) {
            self.selections
                .get(qid)
                .is_some_and(|selected| selected.iter().any(|value| value == choice))
        } else {
            self.answers.get(qid).is_some_and(|value| value == choice)
        }
    }
}

/// Confirmation state for branching the conversation from one durable message when a turn is
/// running or the composer has unsaved text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBranchMessage {
    pub entry_id: String,
    pub row_id: i64,
    pub label: String,
}

/// A provider/model pair selected in the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: String,
    pub provider_label: String,
    pub model: String,
}

impl ModelChoice {
    pub fn label(&self) -> String {
        let provider = self.provider_label.trim();
        if provider.is_empty() {
            self.model.clone()
        } else {
            format!("{provider} · {}", self.model)
        }
    }
}

pub const MAX_ATTACHMENT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentKind {
    Image,
    File,
}

#[derive(Debug, Clone)]
pub struct ComposerAttachment {
    pub id: u64,
    pub name: String,
    pub kind: AttachmentKind,
    pub bytes: Option<Arc<[u8]>>,
    pub loading: bool,
    pub error: Option<String>,
}

impl ComposerAttachment {
    pub fn preview_key(&self) -> String {
        format!("attachment:{}", self.id)
    }
}

#[derive(Debug, Clone)]
pub struct AttachmentUpload {
    pub name: String,
    pub kind: AttachmentKind,
    pub bytes: Arc<[u8]>,
}

#[derive(Debug, Clone)]
pub struct EditingMessage {
    pub entry_id: String,
    pub row_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ModelConfirmation {
    pub provider: String,
    pub provider_label: String,
    pub model: String,
    pub message: String,
    pub token: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Preferences,
    Connection,
    Models,
    Updates,
    Privacy,
    KeybindingsNotifications,
    LanguageBackup,
    PluginsBilling,
    Operations,
    Billing,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentSection {
    #[default]
    General,
    Instructions,
    Model,
    Chat,
    Memory,
    Workspace,
    Limits,
    Safety,
    Skills,
    Toolsets,
    McpServers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentDialog {
    #[default]
    None,
    Create,
    Rename,
    Delete,
}

#[derive(Debug, Clone, Default)]
pub struct AgentModelConfirmation {
    pub profile: String,
    pub provider: String,
    pub provider_label: String,
    pub model: String,
    pub message: String,
}

/// Canonical reasoning ladder (excluding `none`, which is the Thinking toggle).
pub const REASONING_EFFORTS: [&str; 7] =
    ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

pub fn normalize_effort(effort: &str) -> String {
    effort.trim().to_lowercase()
}

/// Resolve an inherited/empty/unrecognized effort to the level shown in the menu. `none` is
/// preserved (thinking off); empty and unknown values fall back to the Hermes default `medium`.
pub fn resolved_effort(effort: &str) -> String {
    let level = normalize_effort(effort);
    if level == "none" {
        return level;
    }
    if REASONING_EFFORTS.contains(&level.as_str()) {
        level
    } else {
        "medium".to_owned()
    }
}

pub fn effort_label(level: &str) -> &'static str {
    match normalize_effort(level).as_str() {
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra High",
        "max" => "Max",
        "ultra" => "Ultra",
        _ => "Medium",
    }
}

pub fn effort_short_label(level: &str) -> &'static str {
    match normalize_effort(level).as_str() {
        "none" => "Off",
        "minimal" => "Min",
        "low" => "Low",
        "medium" => "Med",
        "high" => "High",
        "xhigh" => "XHigh",
        "max" => "Max",
        "ultra" => "Ultra",
        _ => "Med",
    }
}

/// UI-only fields for the remote sign-in card. Password input uses a secure `TextEdit` and the
/// entered string is moved into one background sign-in call, never persisted or logged. OAuth
/// sign-in keeps only the authorize URL and a cancellation flag in memory.
pub struct SignInState {
    pub url: String,
    pub display_host: String,
    pub providers: Vec<AuthProvider>,
    pub provider: String,
    pub auth_flows: Vec<String>,
    pub username: TextEdit,
    pub password: TextEdit,
    /// Validated gateway connection headers (Cloudflare Access, deployment proxy) carried from
    /// the remote endpoint so sign-in, token refresh and ticket minting use the same headers.
    pub headers: BTreeMap<String, String>,
    pub submitting: bool,
    pub oauth_url: Option<String>,
    pub oauth_cancel: Option<Arc<AtomicBool>>,
    /// Active RFC 8628 device-code login (user code + verification URL).
    pub device_login: Option<hermes_protocol::DeviceCodeResponse>,
    /// Selected device-flow endpoint region (`gateway` or `nous_portal`).
    pub cloud_region: String,
    /// True when this card is asking to re-authenticate an expired remote session rather than
    /// starting a fresh connection.
    pub reauth: bool,
    pub reauth_message: Option<String>,
    pub error: Option<String>,
}

impl SignInState {
    pub fn new(
        url: String,
        display_host: String,
        providers: Vec<AuthProvider>,
        provider: String,
        auth_flows: Vec<String>,
    ) -> Self {
        Self {
            url,
            display_host,
            providers,
            provider,
            auth_flows,
            username: TextEdit::new(""),
            password: TextEdit::new("").secure(),
            headers: BTreeMap::new(),
            submitting: false,
            oauth_url: None,
            oauth_cancel: None,
            device_login: None,
            cloud_region: "gateway".to_owned(),
            reauth: false,
            reauth_message: None,
            error: None,
        }
    }

    pub fn provider(&self) -> Option<&AuthProvider> {
        self.providers
            .iter()
            .find(|provider| provider.name == self.provider)
            .or_else(|| self.providers.first())
    }

    pub fn provider_label(&self) -> &str {
        self.provider()
            .map(AuthProvider::label)
            .unwrap_or(&self.provider)
    }

    pub fn oauth_provider(&self) -> Option<&AuthProvider> {
        self.providers
            .iter()
            .find(|provider| provider.uses_oauth())
            .or_else(|| self.providers.first())
    }

    pub fn can_password(&self) -> bool {
        self.provider()
            .is_some_and(|provider| provider.supports_password)
    }

    pub fn uses_oauth(&self) -> bool {
        self.provider()
            .is_some_and(|provider| provider.uses_oauth())
    }

    pub fn oauth_provider_label(&self) -> &str {
        self.oauth_provider()
            .map(AuthProvider::label)
            .unwrap_or("browser sign-in")
    }

    pub fn oauth_waiting(&self) -> bool {
        self.oauth_url.is_some()
    }

    pub fn supports_native_oauth(&self) -> bool {
        self.auth_flows
            .iter()
            .any(|flow| flow.trim().eq_ignore_ascii_case("native_pkce"))
    }

    pub fn ready_to_submit(&self) -> bool {
        self.can_password()
            && !self.submitting
            && !self.username.text.trim().is_empty()
            && !self.password.text.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionTrigger {
    Slash,
    At,
    History,
}

/// Composer autocomplete popover state. Filled from the gateway's `complete.slash` /
/// `complete.path` RPCs or the local/demo fallback when a gateway does not support them.
#[derive(Debug, Clone, Default)]
pub struct ComposerCompletion {
    pub open: bool,
    pub trigger: Option<CompletionTrigger>,
    pub query: String,
    pub items: Vec<CompletionItem>,
    pub selected: usize,
    pub replace_from: Option<usize>,
    pub loading: bool,
    pub error: Option<String>,
    token_start: usize,
    token_end: usize,
}

impl ComposerCompletion {
    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.items.get(self.selected)
    }

    pub fn selected_index(&self) -> Option<usize> {
        if self.items.is_empty() {
            None
        } else {
            Some(self.selected.min(self.items.len() - 1))
        }
    }
}

/// Local commands still handled by the Rune client itself and offered in the `/` popover
/// when the gateway does not provide a catalog/completion answer.
const LOCAL_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "Show available commands"),
    ("/undo", "Undo the last turn"),
    ("/retry", "Retry the latest reply"),
    ("/branch", "Branch this session"),
    ("/fork", "Alias for /branch"),
    ("/compact", "Compact the conversation (optional focus)"),
    ("/compress", "Alias for /compact"),
    ("/rename", "Rename the session: /rename <title>"),
    ("/title", "Alias for /rename"),
    ("/new", "Start a new chat"),
    ("/reset", "Alias for /new"),
    ("/archive", "Archive the session"),
    ("/delete", "Delete the session"),
];

const DEMO_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "Show available commands"),
    ("/undo", "Undo the last turn"),
    ("/retry", "Retry the latest reply"),
    ("/branch", "Branch this session"),
    ("/fork", "Alias for /branch"),
    ("/compact", "Compact the conversation (optional focus)"),
    ("/compress", "Alias for /compact"),
    ("/rename", "Rename the session: /rename <title>"),
    ("/title", "Alias for /rename"),
    ("/new", "Start a new chat"),
    ("/reset", "Alias for /new"),
    ("/archive", "Archive the session"),
    ("/delete", "Delete the session"),
    ("/model", "Switch the model for this chat"),
    ("/reasoning", "Change reasoning effort"),
    ("/deep-research", "Run a deep research skill"),
];

const DEMO_AT_ITEMS: &[(&str, &str, &str)] = &[
    ("@file:src/main.rs", "src/main.rs", "Rust source"),
    ("@file:src/state.rs", "src/state.rs", "Rust source"),
    ("@folder:fixtures", "fixtures", "Folder"),
    ("@diff", "@diff", "Working tree diff"),
    ("@staged", "@staged", "Staged changes"),
];

fn sanitize_pinned_sessions(raw: BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (profile, ids) in raw {
        let profile = profile.trim();
        if profile.is_empty() {
            continue;
        }
        let mut cleaned: Vec<String> = Vec::new();
        for id in ids {
            let id = id.trim();
            if !id.is_empty() && !cleaned.iter().any(|existing| existing == id) {
                cleaned.push(id.to_owned());
            }
        }
        if !cleaned.is_empty() {
            out.insert(profile.to_owned(), cleaned);
        }
    }
    out
}

fn session_row_from_search_hit(hit: &SessionSearchHit) -> SessionRow {
    let snippet = hit.snippet.trim();
    SessionRow {
        id: hit.session_id().to_owned(),
        title: hit.title.clone(),
        preview: if !snippet.is_empty() {
            snippet.to_owned()
        } else {
            hit.preview.clone()
        },
        source: hit.source.clone(),
        model: hit.model.clone(),
        message_count: hit.message_count.unwrap_or(0),
        last_active: hit.last_active.or(hit.session_started),
        ..SessionRow::default()
    }
}

fn cursor_byte_boundary(text: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(text.len());
    while cursor > 0 && !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

/// Detect the completion trigger at the cursor: a slash command line (including its argument
/// text) or an `@` reference token. Returns `(kind, query, token_start_byte, token_end_byte)`.
fn detect_completion_token(
    text: &str,
    cursor: usize,
) -> Option<(CompletionTrigger, String, usize, usize)> {
    let cursor = cursor_byte_boundary(text, cursor);
    let before = &text[..cursor];
    let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let line = &text[line_start..cursor];
    let trimmed_offset = line.len() - line.trim_start().len();
    let line_lead = &line[trimmed_offset..];
    if line_lead.starts_with('/') {
        let slash_start = line_start + trimmed_offset;
        return Some((
            CompletionTrigger::Slash,
            line_lead.to_owned(),
            slash_start,
            cursor,
        ));
    }
    // `@` token: scan back over non-whitespace to the start of the token, requiring the token
    // itself to begin with `@` and the preceding character to be whitespace or line start.
    let rel = line
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(index, ch)| index + ch.len_utf8())
        .unwrap_or(0);
    let token = &line[rel..];
    if token.starts_with('@') && !token.chars().any(char::is_whitespace) {
        return Some((
            CompletionTrigger::At,
            token.to_owned(),
            line_start + rel,
            cursor,
        ));
    }
    None
}

fn local_slash_items(query: &str, catalog: Option<&CommandsCatalogResult>) -> Vec<CompletionItem> {
    if query.contains(char::is_whitespace) {
        return Vec::new();
    }
    let needle = query.trim_start_matches('/').to_ascii_lowercase();
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    if let Some(catalog) = catalog {
        for entry in catalog.entries() {
            let name = entry.text.trim_start_matches('/').to_ascii_lowercase();
            if (needle.is_empty() || name.starts_with(&needle)) && seen.insert(name) {
                items.push(CompletionItem {
                    text: entry.text.clone(),
                    display: entry.text,
                    meta: entry.meta,
                    kind: entry.kind,
                });
            }
        }
    }
    for (command, meta) in LOCAL_SLASH_COMMANDS {
        let name = command.trim_start_matches('/').to_ascii_lowercase();
        if (needle.is_empty() || name.starts_with(&needle)) && seen.insert(name) {
            items.push(CompletionItem {
                text: (*command).to_owned(),
                display: (*command).to_owned(),
                meta: (*meta).to_owned(),
                kind: Some("command".to_owned()),
            });
        }
    }
    items
}

fn demo_slash_items(query: &str) -> Vec<CompletionItem> {
    if query.contains(char::is_whitespace) {
        return Vec::new();
    }
    let needle = query.trim_start_matches('/').to_ascii_lowercase();
    DEMO_SLASH_COMMANDS
        .iter()
        .filter(|(command, _)| {
            let name = command.trim_start_matches('/').to_ascii_lowercase();
            needle.is_empty() || name.starts_with(&needle)
        })
        .map(|(command, meta)| CompletionItem {
            text: (*command).to_owned(),
            display: (*command).to_owned(),
            meta: (*meta).to_owned(),
            kind: Some("command".to_owned()),
        })
        .collect()
}

fn demo_at_items(query: &str) -> Vec<CompletionItem> {
    let needle = query.to_ascii_lowercase();
    DEMO_AT_ITEMS
        .iter()
        .filter(|(text, _, _)| text.to_ascii_lowercase().starts_with(&needle))
        .map(|(text, display, meta)| CompletionItem {
            text: (*text).to_owned(),
            display: (*display).to_owned(),
            meta: (*meta).to_owned(),
            kind: None,
        })
        .collect()
}

#[derive(Debug, Clone)]
struct ActiveSessionEntry {
    runtime_id: String,
    subscription_id: String,
}

/// Full-window image preview state: the normalized source and the matched-motion id
/// shared with the inline chat image so opening/closing can zoom between the two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageViewer {
    pub source: String,
    pub matched: String,
}

/// Full-window Mermaid diagram preview state: original diagram source and anchor key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramViewer {
    pub source: String,
    pub matched: String,
}

/// A tab in the collapsible right-hand sidebar. The agent information tab is always present;
/// image tabs are added from a chat image's context menu and can be closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RightSidebarTab {
    Agent,
    Image {
        id: u64,
        source: String,
        /// Session that produced this image; re-fetches use this scope even after switching.
        session_id: Option<String>,
        /// Profile that produced this image; re-fetches use this scope.
        profile: String,
    },
    Diagram {
        id: u64,
        /// Original Mermaid source (rendered on demand, never persisted).
        source: String,
    },
}

/// App-level context menu opened on a chat image, anchored to the image element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageContextMenu {
    pub source: String,
    pub matched: String,
    /// True for a Mermaid diagram card, false for an image.
    pub diagram: bool,
}

/// Per-profile UI workspace kept in memory so switching profiles does not discard session
/// list/selection, transcript, draft, models, approval/clarify/queue/server-request cards,
/// session panels, errors or routing metadata.
#[derive(Default)]
struct ProfileWorkspace {
    sessions: Vec<SessionRow>,
    sessions_total: i64,
    loading_more_sessions: bool,
    session_archive_view: bool,
    archived_sessions: Vec<SessionRow>,
    archived_sessions_total: i64,
    archived_sessions_loading: bool,
    archived_sessions_loading_more: bool,
    archived_sessions_error: Option<String>,
    archived_sessions_seq: u64,
    confirm_restore_session: Option<String>,
    restoring_archived: Option<String>,
    selected: Option<String>,
    runtime_session: Option<String>,
    execution_generation: Option<i64>,
    session_revision: Option<i64>,
    title: String,
    timeline: Timeline,
    transcript_render_from: usize,
    expanded_tool_groups: HashSet<String>,
    expanded_tool_actions: HashSet<String>,
    expanded_process_notices: HashSet<String>,
    thought_expansion: HashMap<String, bool>,
    stream_reveal: HashMap<String, StreamRevealState>,
    tool_action_preview: Option<ToolActionPreviewState>,
    draft: TextEdit,
    slash_expected_draft: String,
    busy: bool,
    can_stop: bool,
    loading_history: bool,
    loading_initial_chat: bool,
    pending_approval: Option<PendingApproval>,
    approval_command_draft: Option<TextEdit>,
    pending_server_request: Option<PendingServerRequest>,
    queued_server_requests: VecDeque<PendingServerRequest>,
    server_request_submitting: bool,
    server_request_draft: TextEdit,
    server_request_choice: Option<String>,
    queued_admissions: Vec<QueuedAdmission>,
    queue_held: bool,
    queue_fence: Option<QueueFence>,
    queue_edit: Option<QueueEditState>,
    retired_admission_ids: HashSet<String>,
    session_usage: Option<SessionUsageResult>,
    session_stats: Option<SessionStats>,
    session_account_usage: Option<SessionAccountUsage>,
    session_context: Option<ContextBreakdownResult>,
    session_insights_loading: bool,
    session_insights_error: Option<String>,
    session_insights_seq: u64,
    subagents: Option<SubagentListResult>,
    subagent_tail: Option<SubagentTailResult>,
    subagent_error: Option<String>,
    subagent_steer_drafts: HashMap<String, TextEdit>,
    session_control: Option<SessionControlSnapshot>,
    session_control_error: Option<String>,
    rollbacks: Option<RollbackListResult>,
    confirm_rollback: Option<RollbackCheckpoint>,
    confirm_control: Option<String>,
    rollback_restore: Option<RollbackRestoreResult>,
    rollback_refresh_after_resume: bool,
    rollback_diff: Option<RollbackDiffResult>,
    rollback_session_diff: Option<RollbackSessionDiffResult>,
    rollback_error: Option<String>,
    workspace_move: Option<SessionWorkspaceMoveResult>,
    workspace_move_draft: TextEdit,
    pending_clarify: Option<PendingClarify>,
    pending_clarifies: VecDeque<PendingClarify>,
    clarify_drafts: HashMap<String, TextEdit>,
    settled_clarify_ids: HashSet<String>,
    active_sessions: HashMap<String, ActiveSessionEntry>,
    current_active: Option<String>,
    active_session_items: Vec<SessionActiveItem>,
    session_activate_unavailable: bool,
    session_search: TextEdit,
    session_search_hits: Vec<SessionRow>,
    session_search_loading: bool,
    session_search_error: Option<String>,
    session_search_remote_query: String,
    transcript_search_open: bool,
    transcript_search: TextEdit,
    transcript_search_hits: Vec<usize>,
    transcript_search_index: usize,
    rename_open: bool,
    rename_draft: TextEdit,
    confirm_delete: Option<String>,
    session_menu_open: bool,
    active_model: Option<ModelChoice>,
    preferred_model: Option<ModelChoice>,
    pending_model: Option<ModelChoice>,
    pending_model_confirmation: Option<ModelConfirmation>,
    reasoning_effort: String,
    reasoning_effort_wire: String,
    fast_mode: bool,
    service_tier: String,
    model_picker_open: bool,
    model_options_open: bool,
    model_search: TextEdit,
    model_option_busy: bool,
    attachments: Vec<ComposerAttachment>,
    editing: Option<EditingMessage>,
    last_event_seq: Option<i64>,
    replay_epoch: Option<String>,
    replay_seq: u64,
    buffering_events: bool,
    buffered_events: VecDeque<GatewayEvent>,
    replay_gap_pending: bool,
    replay_gap_refreshes: u8,
    applying_replay: bool,
    own_prompt_pending: bool,
    external_turn: bool,
    external_turn_insert_at: Option<usize>,
    error: Option<String>,
    note: Option<String>,
    pending_resume: bool,
    transcript_refresh_seq: u64,
    tool_action_preview_seq: u64,
    connection_key: Option<String>,
    connection_instance: Option<u64>,
}

#[derive(Clone, Default)]
struct ConnectionSecrets {
    token: Option<String>,
    headers: BTreeMap<String, String>,
}

pub struct State {
    pub endpoint: Endpoint,
    pub demo: bool,
    profile_workspaces: HashMap<String, ProfileWorkspace>,
    /// Registry-routed notice stream shared by every profile connection.
    routed_notices: Option<std::sync::mpsc::Receiver<RoutedNotice>>,
    connection_instance: Option<u64>,
    /// True while applying a background profile's notice to its saved workspace: media/RPC
    /// side effects are deferred until that profile becomes active.
    suppress_side_effects: bool,
    /// `Some(true)` forces the dark palette, `Some(false)` the light palette; `None` follows the OS.
    pub appearance: Option<bool>,
    /// Whole-window UI zoom (`1.0` = 100%), applied through `Cx::zoom`.
    pub zoom: f32,
    /// Left sidebar width in logical points, adjusted by dragging its divider.
    sidebar_width: f32,
    /// Whether the collapsible left navigation sidebar is visible.
    left_sidebar_open: bool,
    /// Whether the collapsible right-hand tabbed sidebar is visible.
    right_sidebar_open: bool,
    /// Right sidebar width in logical points, adjusted by dragging its divider.
    right_sidebar_width: f32,
    /// Tabs shown by the right sidebar; index 0 is always [`RightSidebarTab::Agent`].
    right_sidebar_tabs: Vec<RightSidebarTab>,
    right_sidebar_active: usize,
    next_right_sidebar_tab_id: u64,
    /// Context menu for a chat image, if open.
    pub image_context_menu: Option<ImageContextMenu>,
    pub phase: Phase,
    pub host: String,
    pub sessions: Vec<SessionRow>,
    pub sessions_total: i64,
    pub loading_more_sessions: bool,
    /// True when the sidebar shows the archived-session manager instead of active chats.
    pub session_archive_view: bool,
    pub archived_sessions: Vec<SessionRow>,
    archived_sessions_total: i64,
    pub archived_sessions_loading: bool,
    pub archived_sessions_loading_more: bool,
    pub archived_sessions_error: Option<String>,
    archived_sessions_seq: u64,
    /// Archived session awaiting explicit restore confirmation.
    pub confirm_restore_session: Option<String>,
    /// Archived session currently being restored on the gateway.
    pub restoring_archived: Option<String>,
    pub selected: Option<String>,
    /// Runtime id the gateway uses in events; differs from the durable session id.
    pub runtime_session: Option<String>,
    /// Canonical owner's execution generation; required to interrupt a turn or answer a prompt.
    pub execution_generation: Option<i64>,
    pub title: String,
    pub timeline: Timeline,
    /// First transcript entry currently rendered (0 renders the whole timeline). Older entries
    /// above this index arrive asynchronously in chunks after the recent tail paints.
    transcript_render_from: usize,
    transcript_render_scheduled: bool,
    transcript_render_seq: u64,
    /// Tool-action groups the user expanded; groups start collapsed.
    pub expanded_tool_groups: HashSet<String>,
    /// Individual tool actions the user expanded to show their content (epoch + entry id).
    pub expanded_tool_actions: HashSet<String>,
    /// Background-process notices the user expanded to show their raw output (epoch + entry id).
    expanded_process_notices: HashSet<String>,
    /// Explicit thought disclosure overrides (epoch + entry id) -> open; unset follows live state.
    thought_expansion: HashMap<String, bool>,
    /// How new live tool actions are previewed while their group is collapsed.
    pub tool_action_preview_mode: ToolActionPreview,
    /// Transient preview of the newest live action in a collapsed group.
    pub tool_action_preview: Option<ToolActionPreviewState>,
    /// Streaming assistant replies reveal buffered text one source line at a time.
    stream_reveal: HashMap<String, StreamRevealState>,
    pub draft: TextEdit,
    /// Composer autocomplete popover (`/` commands, `@` references, history).
    pub completion: ComposerCompletion,
    command_catalog: Option<CommandsCatalogResult>,
    command_catalog_supported: Option<bool>,
    prompt_history: Vec<String>,
    completion_seq: u64,
    completion_debounce_seq: u64,
    /// Draft snapshot when a slash command was dispatched; slash prefill/send only overwrite an
    /// unchanged (or still empty) composer.
    slash_expected_draft: String,
    /// A send/resume/turn is in flight; session switching and another send wait for it.
    pub busy: bool,
    /// The prompt has been admitted and `session.interrupt` can stop it.
    pub can_stop: bool,
    pub loading_history: bool,
    /// True after the gateway connects while the first session list is fetched and auto-selected,
    /// so the main pane keeps the Connecting view instead of flashing the empty-chat welcome.
    pub loading_initial_chat: bool,
    pub pending_approval: Option<PendingApproval>,
    /// Inline command editor for the open approval card (local copy; the gateway still executes
    /// the original command, so the edited text is for copying into the composer).
    pub approval_command_draft: Option<TextEdit>,
    /// Generic server→client request card (non-approval families).
    pub pending_server_request: Option<PendingServerRequest>,
    queued_server_requests: VecDeque<PendingServerRequest>,
    /// True while the open server-request answer is being written to the socket.
    pub server_request_submitting: bool,
    /// Text typed into the open generic server-request card.
    pub server_request_draft: TextEdit,
    /// Picked structured option on the open server-request card.
    pub server_request_choice: Option<String>,
    /// Server-owned pending admissions for the active session, in owner FIFO order.
    pub queued_admissions: Vec<QueuedAdmission>,
    /// True while a person's Stop holds the owner's queue until `prompt.resume_queue`.
    pub queue_held: bool,
    queue_fence: Option<QueueFence>,
    /// Inline edit of one queued admission (`prompt.replace_queued`).
    pub queue_edit: Option<QueueEditState>,
    /// Admission ids that recently left the queue; late receipts for them must not resurrect
    /// stale editable rows.
    retired_admission_ids: HashSet<String>,
    // ── session insights / subagents / controls / rollback ──────────────────────────────
    pub session_usage: Option<SessionUsageResult>,
    pub session_stats: Option<SessionStats>,
    pub session_account_usage: Option<SessionAccountUsage>,
    pub session_context: Option<ContextBreakdownResult>,
    pub session_insights_loading: bool,
    pub session_insights_error: Option<String>,
    session_insights_seq: u64,
    pub subagents: Option<SubagentListResult>,
    pub subagent_tail: Option<SubagentTailResult>,
    pub subagent_error: Option<String>,
    subagent_steer_drafts: HashMap<String, TextEdit>,
    pub session_control: Option<SessionControlSnapshot>,
    pub session_control_error: Option<String>,
    pub rollbacks: Option<RollbackListResult>,
    /// Checkpoint awaiting explicit confirmation before an irreversible restore RPC.
    pub confirm_rollback: Option<RollbackCheckpoint>,
    /// Destructive session control action (`goal.clear`, `loop.stop`, `heartbeat.clear`)
    /// awaiting explicit confirmation before dispatch.
    pub confirm_control: Option<String>,
    pub rollback_restore: Option<RollbackRestoreResult>,
    /// Set after a restore rewound history; refresh the checkpoint list once the fresh snapshot
    /// has been applied.
    rollback_refresh_after_resume: bool,
    pub rollback_diff: Option<RollbackDiffResult>,
    pub rollback_session_diff: Option<RollbackSessionDiffResult>,
    pub rollback_error: Option<String>,
    pub workspace_move: Option<SessionWorkspaceMoveResult>,
    pub workspace_move_draft: TextEdit,
    pub pending_clarify: Option<PendingClarify>,
    pending_clarifies: VecDeque<PendingClarify>,
    clarify_drafts: HashMap<String, TextEdit>,
    /// Prompt ids already settled by the gateway; late RPC failures must not resurrect them.
    pub settled_clarify_ids: HashSet<String>,
    /// Sessions attached through this connection; keyed by stored session id.
    active_sessions: HashMap<String, ActiveSessionEntry>,
    current_active: Option<String>,
    /// Last `session.active_list` answer (reconnect reconciliation).
    pub active_session_items: Vec<SessionActiveItem>,
    /// True after `session.activate` returned -32601 on this connection; opening sessions then
    /// goes straight to `session.resume` without retrying the missing method.
    pub session_activate_unavailable: bool,
    pub sign_in: Option<SignInState>,
    // ── multi-profile / bots ────────────────────────────────────────────────────────────────
    pub profile: String,
    pub profiles: Vec<ProfileRow>,
    pub profile_picker_open: bool,
    // ── session management ─────────────────────────────────────────────────────────────────
    pub session_search: TextEdit,
    /// Gateway search results for the current sidebar query (empty means local filter).
    pub session_search_hits: Vec<SessionRow>,
    pub session_search_loading: bool,
    pub session_search_error: Option<String>,
    session_search_remote_query: String,
    session_search_seq: u64,
    // ── in-transcript search (Ctrl+F) ───────────────────────────────────────────────────────
    pub transcript_search_open: bool,
    pub transcript_search: TextEdit,
    pub transcript_search_hits: Vec<usize>,
    pub transcript_search_index: usize,
    pub rename_open: bool,
    pub rename_draft: TextEdit,
    pub confirm_delete: Option<String>,
    /// Session action (`…`) menu for the selected row.
    pub session_menu_open: bool,
    /// Pending confirmation for branching from a specific message (busy turn / draft present).
    pub pending_branch_message: Option<PendingBranchMessage>,
    /// True while a message-level branch RPC is in flight.
    pub branch_busy: bool,
    /// Pinned session ids per profile (safe local preference; ids only).
    pub pinned_sessions: BTreeMap<String, Vec<String>>,
    pub settings_open: bool,
    pub settings_section: SettingsSection,
    pub settings_search: TextEdit,
    /// Connection request headers are edited in memory only; values are never persisted.
    pub connection_headers_draft: TextEdit,
    pub connection_headers_error: Option<String>,
    pub saved_connections: Vec<crate::preferences::SavedConnection>,
    pub active_connection_id: Option<String>,
    connection_secrets: HashMap<String, ConnectionSecrets>,
    pub connection_dialog_open: bool,
    pub connection_editing_id: Option<String>,
    pub connection_form_label: TextEdit,
    pub connection_form_url: TextEdit,
    pub connection_form_kind: String,
    pub connection_form_auth: String,
    pub connection_form_token: TextEdit,
    pub connection_form_headers: TextEdit,
    pub connection_form_profile: TextEdit,
    pub connection_form_error: Option<String>,
    pub connection_status: Option<String>,
    pub connection_error: Option<String>,
    pub settings_model_open: bool,
    pub settings_model_search: TextEdit,
    // ── agents / bot appearance ─────────────────────────────────────────────────────────────
    pub agents_open: bool,
    pub agent_search: TextEdit,
    pub agent_settings_profile: Option<String>,
    pub agent_title_draft: TextEdit,
    pub agent_busy: bool,
    pub agent_error: Option<String>,
    agent_seq: u64,
    pub agent_section: AgentSection,
    pub agent_describe: Option<ProfilesDescribeResult>,
    pub agent_describe_for: Option<String>,
    pub agent_describe_loading: bool,
    agent_describe_seq: u64,
    pub agent_soul_draft: TextEdit,
    pub agent_soul_baseline: String,
    pub agent_soul_busy: bool,
    agent_soul_seq: u64,
    pub agent_description_draft: TextEdit,
    pub agent_description_baseline: String,
    pub agent_description_busy: bool,
    agent_description_seq: u64,
    pub agent_disabled_skills_draft: Vec<String>,
    pub agent_disabled_skills_baseline: Vec<String>,
    pub agent_toolsets_pinned_draft: bool,
    pub agent_toolsets_pinned_baseline: bool,
    pub agent_toolsets_enabled_draft: Vec<String>,
    pub agent_toolsets_enabled_baseline: Vec<String>,
    pub agent_mcp_enabled_draft: Vec<String>,
    pub agent_mcp_enabled_baseline: Vec<String>,
    pub agent_capabilities_busy: bool,
    agent_capabilities_seq: u64,
    pub agent_config_loading: bool,
    pub agent_config_busy: bool,
    agent_config_seq: u64,
    pub agent_config_for: Option<String>,
    pub agent_config_schema: HashMap<String, ConfigFieldSchema>,
    pub agent_config_values: HashMap<String, Value>,
    pub agent_config_drafts: HashMap<String, Value>,
    pub agent_config_text_baseline: HashMap<String, String>,
    pub agent_config_text: HashMap<String, TextEdit>,
    pub agent_config_select_open: Option<String>,
    pub agent_config_select_search: TextEdit,
    demo_agent_configs: HashMap<String, Value>,
    pub agent_model_providers: Vec<ModelProvider>,
    pub agent_model_loading: bool,
    pub agent_model_busy: bool,
    agent_model_seq: u64,
    pub pending_agent_model_confirmation: Option<AgentModelConfirmation>,
    pub agent_dialog: AgentDialog,
    pub agent_dialog_name: TextEdit,
    pub agent_dialog_clone_from: Option<String>,
    pub agent_dialog_target: Option<String>,
    pub agent_dialog_soul: TextEdit,
    pub agent_manage_busy: bool,
    agent_manage_seq: u64,
    pub default_profile: Option<String>,
    pub notification_sound: bool,
    pub compact_keybindings: bool,
    pub chat_width: ChatWidth,
    pub locale: String,
    pub backup_encrypted: bool,
    pub plugins_enabled: bool,
    pub usage_alerts: bool,
    pub cloud_region: String,
    pub keybindings: BTreeMap<String, String>,
    pub keybinding_editing: Option<KeybindingAction>,
    pub keybinding_draft: TextEdit,
    pub keybinding_error: Option<String>,
    pub keybinding_status: Option<String>,
    pub backup_path_draft: TextEdit,
    pub backup_passphrase_draft: TextEdit,
    pub backup_new_passphrase_draft: TextEdit,
    pub backup_status: Option<String>,
    pub backup_error: Option<String>,
    pub billing_loading: bool,
    pub billing_error: Option<String>,
    pub billing_data: Option<Value>,
    billing_seq: u64,
    pub system_loading: bool,
    pub system_error: Option<String>,
    pub system_data: Option<Value>,
    system_seq: u64,
    pub operations_module: OperationalModule,
    pub operations_loading: bool,
    pub operations_error: Option<String>,
    pub operations_data: Option<Value>,
    operations_seq: u64,
    demo_agent_souls: HashMap<String, String>,
    pub avatar_photos: crate::media::MediaStore,
    // ── model / provider picker ─────────────────────────────────────────────────────────────
    pub model_providers: Vec<ModelProvider>,
    pub model_catalog_loading: bool,
    /// Profile default from `model.options` with no session context.
    pub default_model: Option<ModelChoice>,
    /// Model/provider of the currently selected live session (from snapshots/events/switch).
    pub active_model: Option<ModelChoice>,
    /// Last model the user picked in this run; starts new chats with it.
    pub preferred_model: Option<ModelChoice>,
    /// Explicit pick for the current unsent new chat.
    pub pending_model: Option<ModelChoice>,
    /// Guarded model switch awaiting explicit confirmation.
    pub pending_model_confirmation: Option<ModelConfirmation>,
    pub model_picker_open: bool,
    pub model_search: TextEdit,
    /// Most-recently used models, newest first (this run only).
    pub recent_models: Vec<ModelChoice>,
    /// Secondary model-options popup for the currently chosen model.
    pub model_options_open: bool,
    /// Current context's reasoning effort (`none` = thinking off, empty = inherit).
    pub reasoning_effort: String,
    /// The level the gateway route actually sends when it clamps the pick (from session.info).
    pub reasoning_effort_wire: String,
    pub fast_mode: bool,
    pub service_tier: String,
    /// A model-option RPC is in flight; option controls wait for it.
    pub model_option_busy: bool,
    /// Inline media decoded from `MEDIA:` directives in assistant replies.
    pub media: crate::media::MediaStore,
    /// Local audio/video players for `MEDIA:` / `@file:` media shown in the transcript.
    pub media_players: HashMap<String, rune::Player>,
    /// Files/images staged in the composer for the next turn.
    pub attachments: Vec<ComposerAttachment>,
    /// Active edit-and-resend target for the latest user turn.
    pub editing: Option<EditingMessage>,
    /// True while a file drag hovers the window.
    pub drop_hover: bool,
    /// Source path and matched-motion id of the image open in the full-window preview overlay.
    pub image_viewer: Option<ImageViewer>,
    pub diagram_viewer: Option<DiagramViewer>,
    last_event_seq: Option<i64>,
    replay_epoch: Option<String>,
    replay_seq: u64,
    /// While a reconnect resume/replay is in flight, hold live frames instead of applying them
    /// to a transcript the snapshot is about to replace. Draining them after the replay with the
    /// monotonic seq watermark deduplicates the overlap without skipping a gap.
    buffering_events: bool,
    buffered_events: VecDeque<GatewayEvent>,
    /// A `session.replay_gap` arrived and the transcript must be refreshed from a fresh snapshot
    /// instead of silently missing events.
    replay_gap_pending: bool,
    /// Refresh attempts performed for replay gaps on this session selection/connection; at most
    /// one automatic refresh is allowed to avoid a snapshot/gap loop.
    replay_gap_refreshes: u8,
    /// True while a `session.events.since` answer and parked live frames are being applied, so a
    /// replay-gap refresh waits for the current replay pass to finish.
    applying_replay: bool,
    /// A prompt we rendered optimistically is waiting for its own `message.start`. Any other
    /// `message.start` on the selected session belongs to another client and has no local user row.
    own_prompt_pending: bool,
    /// The current live turn was started by another client; completion re-reads the durable
    /// user rows so a prompt persisted after `message.start` still appears.
    external_turn: bool,
    external_turn_insert_at: Option<usize>,
    transcript_refresh_seq: u64,
    tool_action_preview_seq: u64,
    pub session_revision: Option<i64>,
    pub error: Option<String>,
    pub note: Option<String>,
    pub handle: Option<AppHandle<State>>,
    /// In-app updater state (checks GitHub Releases, stages verified updates).
    pub updater: crate::updater::Updater,
    /// Version recorded in preferences before this launch (for the one-time What's new banner).
    pub last_seen_version: Option<String>,
    /// Show the one-time "updated to this version" banner with a changelog link.
    pub show_whats_new_banner: bool,
    /// Rune's repaint waker captured at setup; used to start the updater after preferences load.
    app_waker: Option<rune::Waker>,
    pub client: Option<GatewayClient>,
    /// Independent gateway connections keyed by profile name. The active profile's client is
    /// mirrored in `client`; additional profile entries stay alive without touching this UI.
    pub connections: ConnectionRegistry,
    connection_key: Option<String>,
    connect_gen: u64,
    sessions_seq: u64,
    history_seq: u64,
    send_seq: u64,
    auto_selected: bool,
    /// Set when an established connection drops with a selected session; the next successful
    /// connection reattaches it from a fresh snapshot instead of showing a stale transcript.
    pending_resume: bool,
    reconnect_attempt: u32,
    /// Per-client seed mixed into reconnect backoff jitter so clients do not redial together.
    reconnect_jitter_seed: u64,
    /// True while start_connect is running an attempt scheduled by the reconnect backoff.
    auto_reconnect: bool,
    models_seq: u64,
    active_model_seq: u64,
    model_switch_seq: u64,
    model_option_seq: u64,
    next_attachment_id: u64,
    session_action_seq: u64,
}

/// Run a non-local slash command on the gateway: `slash.exec` first, then `command.dispatch`
/// for older gateways that only implement the legacy executor.
fn run_gateway_slash_command(
    client: &GatewayClient,
    runtime: &str,
    command: &str,
) -> Result<SlashExecResult, ProtocolError> {
    match client.request("slash.exec", slash_exec_params(runtime, command)) {
        Ok(value) => parse_value::<SlashExecResult>(value, "slash.exec"),
        Err(error) if error.is_method_not_found() => {
            let (name, arg) = State::split_slash_command(command);
            client
                .request(
                    "command.dispatch",
                    command_dispatch_params(name, arg, Some(runtime)),
                )
                .and_then(|value| parse_value::<SlashExecResult>(value, "command.dispatch"))
        }
        Err(error) => Err(error),
    }
}

/// Call one module's read methods (guarded by `request_operation`), combining successful values
/// and surfacing non-missing errors while tolerating older gateways that omit optional methods.
fn collect_operation_requests(
    client: &GatewayClient,
    requests: &[(OperationalModule, &str)],
) -> Result<Value, ProtocolError> {
    let mut out = serde_json::Map::new();
    let mut last_error = None;
    for (module, method) in requests {
        match request_operation(client, *module, method, json!({})) {
            Ok(mut value) => {
                redact_operation_value(&mut value);
                out.insert((*method).to_owned(), value);
            }
            Err(error) if error.is_method_not_found() => {}
            Err(error) => last_error = Some(error),
        }
    }
    if out.is_empty() {
        return Err(last_error.unwrap_or_else(|| {
            ProtocolError::Rejected("The gateway did not report operational data.".to_owned())
        }));
    }
    Ok(Value::Object(out))
}

/// Recursively mask fields that look like credentials before rendering operational module data.
fn redact_operation_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                let lower = key.to_ascii_lowercase();
                let counter_key =
                    lower == "tokens" || lower.ends_with("_tokens") || lower.ends_with("_count");
                if !counter_key
                    && [
                        "token",
                        "secret",
                        "password",
                        "authorization",
                        "cookie",
                        "api_key",
                        "apikey",
                    ]
                    .iter()
                    .any(|needle| lower.contains(needle))
                {
                    *item = Value::String("••••".to_owned());
                } else {
                    redact_operation_value(item);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_operation_value(item);
            }
        }
        _ => {}
    }
}

/// Base reconnect delay before per-attempt deterministic jitter.
fn reconnect_base_delay_ms(attempt: u32) -> u64 {
    match attempt {
        0 | 1 => 500,
        2 => 1_000,
        3 => 2_000,
        4 => 3_000,
        5 => 5_000,
        6 => 8_000,
        _ => 10_000,
    }
}

static NEXT_CLIENT_SEED: AtomicU64 = AtomicU64::new(1);

fn mix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn fresh_reconnect_seed() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let pid = u64::from(std::process::id());
    let counter = NEXT_CLIENT_SEED.fetch_add(1, Ordering::Relaxed);
    mix64(now ^ pid.rotate_left(32) ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// Capped exponential backoff with per-client jitter so multiple clients do not redial a
/// restarted gateway in lockstep.
fn reconnect_backoff(attempt: u32, client_seed: u64) -> Duration {
    let base = reconnect_base_delay_ms(attempt);
    let seed_jitter = mix64(client_seed) % 250;
    let attempt_spread = (u64::from(attempt).wrapping_mul(137)) % 250;
    let jitter = (seed_jitter + attempt_spread) % 250;
    Duration::from_millis(base + jitter)
}

fn saved_connection_slug(label: &str) -> String {
    let mut slug = String::new();
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "connection".to_owned()
    } else {
        slug
    }
}

fn default_backup_path() -> String {
    crate::preferences::default_path()
        .and_then(|path| path.parent().map(|dir| dir.join("hermes-rune-backup.hrb")))
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "hermes-rune-backup.hrb".to_owned())
}

impl State {
    pub fn new(endpoint: Endpoint, handle: Option<AppHandle<State>>) -> Self {
        let mut connections = ConnectionRegistry::new();
        let routed_notices = connections.route_notices();
        let mut state = Self {
            endpoint,
            demo: false,
            profile_workspaces: HashMap::new(),
            appearance: None,
            zoom: 1.0,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            left_sidebar_open: true,
            right_sidebar_open: false,
            right_sidebar_width: RIGHT_SIDEBAR_DEFAULT_WIDTH,
            right_sidebar_tabs: vec![RightSidebarTab::Agent],
            right_sidebar_active: 0,
            next_right_sidebar_tab_id: 1,
            image_context_menu: None,
            phase: Phase::Connecting,
            host: "Connecting…".to_owned(),
            sessions: Vec::new(),
            sessions_total: 0,
            loading_more_sessions: false,
            session_archive_view: false,
            archived_sessions: Vec::new(),
            archived_sessions_total: 0,
            archived_sessions_loading: false,
            archived_sessions_loading_more: false,
            archived_sessions_error: None,
            archived_sessions_seq: 0,
            confirm_restore_session: None,
            restoring_archived: None,
            selected: None,
            runtime_session: None,
            execution_generation: None,
            title: "Hermes".to_owned(),
            timeline: Timeline::new(),
            transcript_render_from: 0,
            transcript_render_scheduled: false,
            transcript_render_seq: 0,
            expanded_tool_groups: HashSet::new(),
            expanded_tool_actions: HashSet::new(),
            expanded_process_notices: HashSet::new(),
            thought_expansion: HashMap::new(),
            tool_action_preview_mode: ToolActionPreview::default(),
            tool_action_preview: None,
            stream_reveal: HashMap::new(),
            draft: TextEdit::new(""),
            completion: ComposerCompletion::default(),
            command_catalog: None,
            command_catalog_supported: None,
            prompt_history: Vec::new(),
            completion_seq: 0,
            completion_debounce_seq: 0,
            slash_expected_draft: String::new(),
            busy: false,
            can_stop: false,
            loading_history: false,
            loading_initial_chat: false,
            pending_approval: None,
            approval_command_draft: None,
            pending_server_request: None,
            queued_server_requests: VecDeque::new(),
            server_request_submitting: false,
            server_request_draft: TextEdit::new(""),
            server_request_choice: None,
            queued_admissions: Vec::new(),
            queue_held: false,
            queue_fence: None,
            queue_edit: None,
            retired_admission_ids: HashSet::new(),
            session_usage: None,
            session_stats: None,
            session_account_usage: None,
            session_context: None,
            session_insights_loading: false,
            session_insights_error: None,
            session_insights_seq: 0,
            subagents: None,
            subagent_tail: None,
            subagent_error: None,
            subagent_steer_drafts: HashMap::new(),
            session_control: None,
            session_control_error: None,
            rollbacks: None,
            confirm_rollback: None,
            confirm_control: None,
            rollback_restore: None,
            rollback_refresh_after_resume: false,
            rollback_diff: None,
            rollback_session_diff: None,
            rollback_error: None,
            workspace_move: None,
            workspace_move_draft: TextEdit::new(""),
            pending_clarify: None,
            pending_clarifies: VecDeque::new(),
            clarify_drafts: HashMap::new(),
            settled_clarify_ids: HashSet::new(),
            active_sessions: HashMap::new(),
            current_active: None,
            active_session_items: Vec::new(),
            session_activate_unavailable: false,
            sign_in: None,
            profile: "default".to_owned(),
            profiles: Vec::new(),
            profile_picker_open: false,
            session_search: TextEdit::new(""),
            session_search_hits: Vec::new(),
            session_search_loading: false,
            session_search_error: None,
            session_search_remote_query: String::new(),
            session_search_seq: 0,
            transcript_search_open: false,
            transcript_search: TextEdit::new(""),
            transcript_search_hits: Vec::new(),
            transcript_search_index: 0,
            rename_open: false,
            rename_draft: TextEdit::new(""),
            confirm_delete: None,
            session_menu_open: false,
            pending_branch_message: None,
            branch_busy: false,
            pinned_sessions: BTreeMap::new(),
            settings_open: false,
            settings_section: SettingsSection::default(),
            settings_search: TextEdit::new(""),
            connection_headers_draft: TextEdit::new(""),
            connection_headers_error: None,
            saved_connections: Vec::new(),
            active_connection_id: None,
            connection_secrets: HashMap::new(),
            connection_dialog_open: false,
            connection_editing_id: None,
            connection_form_label: TextEdit::new(""),
            connection_form_url: TextEdit::new(""),
            connection_form_kind: "remote".to_owned(),
            connection_form_auth: "token".to_owned(),
            connection_form_token: TextEdit::new("").secure(),
            connection_form_headers: TextEdit::new("").secure(),
            connection_form_profile: TextEdit::new(""),
            connection_form_error: None,
            connection_status: None,
            connection_error: None,
            settings_model_open: false,
            settings_model_search: TextEdit::new(""),
            agents_open: false,
            agent_search: TextEdit::new(""),
            agent_settings_profile: None,
            agent_title_draft: TextEdit::new(""),
            agent_busy: false,
            agent_error: None,
            agent_seq: 0,
            agent_section: AgentSection::General,
            agent_describe: None,
            agent_describe_for: None,
            agent_describe_loading: false,
            agent_describe_seq: 0,
            agent_soul_draft: TextEdit::new(""),
            agent_soul_baseline: String::new(),
            agent_soul_busy: false,
            agent_soul_seq: 0,
            agent_description_draft: TextEdit::new(""),
            agent_description_baseline: String::new(),
            agent_description_busy: false,
            agent_description_seq: 0,
            agent_disabled_skills_draft: Vec::new(),
            agent_disabled_skills_baseline: Vec::new(),
            agent_toolsets_pinned_draft: false,
            agent_toolsets_pinned_baseline: false,
            agent_toolsets_enabled_draft: Vec::new(),
            agent_toolsets_enabled_baseline: Vec::new(),
            agent_mcp_enabled_draft: Vec::new(),
            agent_mcp_enabled_baseline: Vec::new(),
            agent_capabilities_busy: false,
            agent_capabilities_seq: 0,
            agent_config_loading: false,
            agent_config_busy: false,
            agent_config_seq: 0,
            agent_config_for: None,
            agent_config_schema: HashMap::new(),
            agent_config_values: HashMap::new(),
            agent_config_drafts: HashMap::new(),
            agent_config_text_baseline: HashMap::new(),
            agent_config_text: HashMap::new(),
            agent_config_select_open: None,
            agent_config_select_search: TextEdit::new(""),
            demo_agent_configs: HashMap::new(),
            agent_model_providers: Vec::new(),
            agent_model_loading: false,
            agent_model_busy: false,
            agent_model_seq: 0,
            pending_agent_model_confirmation: None,
            agent_dialog: AgentDialog::None,
            agent_dialog_name: TextEdit::new(""),
            agent_dialog_clone_from: None,
            agent_dialog_target: None,
            agent_dialog_soul: TextEdit::new(""),
            agent_manage_busy: false,
            agent_manage_seq: 0,
            default_profile: None,
            notification_sound: true,
            compact_keybindings: false,
            chat_width: ChatWidth::default(),
            locale: "system".to_owned(),
            backup_encrypted: true,
            plugins_enabled: true,
            usage_alerts: true,
            cloud_region: "gateway".to_owned(),
            keybindings: crate::keybindings::default_bindings(),
            keybinding_editing: None,
            keybinding_draft: TextEdit::new(""),
            keybinding_error: None,
            keybinding_status: None,
            backup_path_draft: TextEdit::new(default_backup_path()),
            backup_passphrase_draft: TextEdit::new("").secure(),
            backup_new_passphrase_draft: TextEdit::new("").secure(),
            backup_status: None,
            backup_error: None,
            billing_loading: false,
            billing_error: None,
            billing_data: None,
            billing_seq: 0,
            system_loading: false,
            system_error: None,
            system_data: None,
            system_seq: 0,
            operations_module: OperationalModule::default(),
            operations_loading: false,
            operations_error: None,
            operations_data: None,
            operations_seq: 0,
            demo_agent_souls: HashMap::new(),
            avatar_photos: crate::media::MediaStore::default(),
            model_providers: Vec::new(),
            model_catalog_loading: false,
            default_model: None,
            active_model: None,
            preferred_model: None,
            pending_model: None,
            pending_model_confirmation: None,
            model_picker_open: false,
            model_search: TextEdit::new(""),
            recent_models: Vec::new(),
            model_options_open: false,
            reasoning_effort: String::new(),
            reasoning_effort_wire: String::new(),
            fast_mode: false,
            service_tier: String::new(),
            model_option_busy: false,
            media: crate::media::MediaStore::default(),
            media_players: HashMap::new(),
            attachments: Vec::new(),
            editing: None,
            drop_hover: false,
            image_viewer: None,
            diagram_viewer: None,
            last_event_seq: None,
            replay_epoch: None,
            replay_seq: 0,
            buffering_events: false,
            buffered_events: VecDeque::new(),
            replay_gap_pending: false,
            replay_gap_refreshes: 0,
            applying_replay: false,
            own_prompt_pending: false,
            external_turn: false,
            external_turn_insert_at: None,
            transcript_refresh_seq: 0,
            tool_action_preview_seq: 0,
            session_revision: None,
            error: None,
            note: None,
            handle,
            updater: crate::updater::Updater::default(),
            last_seen_version: None,
            show_whats_new_banner: false,
            app_waker: None,
            client: None,
            connections,
            routed_notices,
            connection_instance: None,
            suppress_side_effects: false,
            connection_key: None,
            connect_gen: 0,
            sessions_seq: 0,
            history_seq: 0,
            send_seq: 0,
            auto_selected: false,
            pending_resume: false,
            reconnect_attempt: 0,
            reconnect_jitter_seed: fresh_reconnect_seed(),
            auto_reconnect: false,
            models_seq: 0,
            active_model_seq: 0,
            model_switch_seq: 0,
            model_option_seq: 0,
            next_attachment_id: 0,
            session_action_seq: 0,
        };
        state.start_routed_notice_bridge();
        state
    }

    pub fn profile_label(&self) -> String {
        self.profiles
            .iter()
            .find(|row| row.name == self.profile)
            .map(profile_label_for)
            .unwrap_or_else(|| profile_label_for_name(&self.profile))
    }

    pub fn fetch_profiles(&mut self) {
        if self.demo {
            self.profiles = demo_profiles();
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes profiles.list", move || {
            let result = client
                .request("profiles.list", profiles_list_params(false))
                .and_then(|value| parse_value::<ProfilesListResult>(value, "profiles.list"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                if let Ok(list) = result {
                    s.profiles = list.profiles;
                    s.sync_avatar_photos();
                    if !s.profiles.is_empty() && !s.profiles.iter().any(|row| row.name == s.profile)
                    {
                        let fallback = s
                            .profiles
                            .iter()
                            .find(|row| row.is_default)
                            .or_else(|| s.profiles.first())
                            .map(|row| row.name.clone());
                        if let Some(name) = fallback {
                            s.switch_profile_state(&name);
                            if let Some(client) = &s.client {
                                client.set_profile(Some(&s.profile));
                            }
                            s.fetch_model_defaults(false);
                            s.refresh_sessions();
                        }
                    } else if s.phase == Phase::Ready
                        && s.profile != "default"
                        && !s.busy
                        && s.profiles
                            .iter()
                            .any(|row| row.name == s.profile && !row.path.trim().is_empty())
                    {
                        // A persisted non-default profile starts before the roster is known; now
                        // that its home path arrived, re-list through the local REST path.
                        s.refresh_sessions();
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn toggle_profile_picker(&mut self) {
        if self.phase != Phase::Ready && !self.demo {
            return;
        }
        self.profile_picker_open = !self.profile_picker_open;
        if self.profile_picker_open {
            self.model_picker_open = false;
            self.model_options_open = false;
        }
    }

    pub fn close_profile_picker(&mut self) {
        self.profile_picker_open = false;
    }

    /// Swap every session-scoped field between the live UI and one profile workspace without
    /// cloning; used for profile switching and background routed notices.
    fn swap_profile_workspace(&mut self, workspace: &mut ProfileWorkspace) {
        std::mem::swap(&mut self.sessions, &mut workspace.sessions);
        std::mem::swap(&mut self.sessions_total, &mut workspace.sessions_total);
        std::mem::swap(
            &mut self.loading_more_sessions,
            &mut workspace.loading_more_sessions,
        );
        std::mem::swap(
            &mut self.session_archive_view,
            &mut workspace.session_archive_view,
        );
        std::mem::swap(
            &mut self.archived_sessions,
            &mut workspace.archived_sessions,
        );
        std::mem::swap(
            &mut self.archived_sessions_total,
            &mut workspace.archived_sessions_total,
        );
        std::mem::swap(
            &mut self.archived_sessions_loading,
            &mut workspace.archived_sessions_loading,
        );
        std::mem::swap(
            &mut self.archived_sessions_loading_more,
            &mut workspace.archived_sessions_loading_more,
        );
        std::mem::swap(
            &mut self.archived_sessions_error,
            &mut workspace.archived_sessions_error,
        );
        std::mem::swap(
            &mut self.archived_sessions_seq,
            &mut workspace.archived_sessions_seq,
        );
        std::mem::swap(
            &mut self.confirm_restore_session,
            &mut workspace.confirm_restore_session,
        );
        std::mem::swap(
            &mut self.restoring_archived,
            &mut workspace.restoring_archived,
        );
        std::mem::swap(&mut self.selected, &mut workspace.selected);
        std::mem::swap(&mut self.runtime_session, &mut workspace.runtime_session);
        std::mem::swap(
            &mut self.execution_generation,
            &mut workspace.execution_generation,
        );
        std::mem::swap(&mut self.session_revision, &mut workspace.session_revision);
        std::mem::swap(&mut self.title, &mut workspace.title);
        std::mem::swap(&mut self.timeline, &mut workspace.timeline);
        std::mem::swap(
            &mut self.transcript_render_from,
            &mut workspace.transcript_render_from,
        );
        std::mem::swap(
            &mut self.expanded_tool_groups,
            &mut workspace.expanded_tool_groups,
        );
        std::mem::swap(
            &mut self.expanded_tool_actions,
            &mut workspace.expanded_tool_actions,
        );
        std::mem::swap(
            &mut self.expanded_process_notices,
            &mut workspace.expanded_process_notices,
        );
        std::mem::swap(
            &mut self.thought_expansion,
            &mut workspace.thought_expansion,
        );
        std::mem::swap(&mut self.stream_reveal, &mut workspace.stream_reveal);
        std::mem::swap(
            &mut self.tool_action_preview,
            &mut workspace.tool_action_preview,
        );
        std::mem::swap(&mut self.draft, &mut workspace.draft);
        std::mem::swap(
            &mut self.slash_expected_draft,
            &mut workspace.slash_expected_draft,
        );
        std::mem::swap(&mut self.busy, &mut workspace.busy);
        std::mem::swap(&mut self.can_stop, &mut workspace.can_stop);
        std::mem::swap(&mut self.loading_history, &mut workspace.loading_history);
        std::mem::swap(
            &mut self.loading_initial_chat,
            &mut workspace.loading_initial_chat,
        );
        std::mem::swap(&mut self.pending_approval, &mut workspace.pending_approval);
        std::mem::swap(
            &mut self.approval_command_draft,
            &mut workspace.approval_command_draft,
        );
        std::mem::swap(
            &mut self.pending_server_request,
            &mut workspace.pending_server_request,
        );
        std::mem::swap(
            &mut self.queued_server_requests,
            &mut workspace.queued_server_requests,
        );
        std::mem::swap(
            &mut self.server_request_submitting,
            &mut workspace.server_request_submitting,
        );
        std::mem::swap(
            &mut self.server_request_draft,
            &mut workspace.server_request_draft,
        );
        std::mem::swap(
            &mut self.server_request_choice,
            &mut workspace.server_request_choice,
        );
        std::mem::swap(
            &mut self.queued_admissions,
            &mut workspace.queued_admissions,
        );
        std::mem::swap(&mut self.queue_held, &mut workspace.queue_held);
        std::mem::swap(&mut self.queue_fence, &mut workspace.queue_fence);
        std::mem::swap(&mut self.queue_edit, &mut workspace.queue_edit);
        std::mem::swap(
            &mut self.retired_admission_ids,
            &mut workspace.retired_admission_ids,
        );
        std::mem::swap(&mut self.session_usage, &mut workspace.session_usage);
        std::mem::swap(&mut self.session_stats, &mut workspace.session_stats);
        std::mem::swap(
            &mut self.session_account_usage,
            &mut workspace.session_account_usage,
        );
        std::mem::swap(&mut self.session_context, &mut workspace.session_context);
        std::mem::swap(
            &mut self.session_insights_loading,
            &mut workspace.session_insights_loading,
        );
        std::mem::swap(
            &mut self.session_insights_error,
            &mut workspace.session_insights_error,
        );
        std::mem::swap(
            &mut self.session_insights_seq,
            &mut workspace.session_insights_seq,
        );
        std::mem::swap(&mut self.subagents, &mut workspace.subagents);
        std::mem::swap(&mut self.subagent_tail, &mut workspace.subagent_tail);
        std::mem::swap(&mut self.subagent_error, &mut workspace.subagent_error);
        std::mem::swap(
            &mut self.subagent_steer_drafts,
            &mut workspace.subagent_steer_drafts,
        );
        std::mem::swap(&mut self.session_control, &mut workspace.session_control);
        std::mem::swap(
            &mut self.session_control_error,
            &mut workspace.session_control_error,
        );
        std::mem::swap(&mut self.rollbacks, &mut workspace.rollbacks);
        std::mem::swap(&mut self.confirm_rollback, &mut workspace.confirm_rollback);
        std::mem::swap(&mut self.confirm_control, &mut workspace.confirm_control);
        std::mem::swap(&mut self.rollback_restore, &mut workspace.rollback_restore);
        std::mem::swap(
            &mut self.rollback_refresh_after_resume,
            &mut workspace.rollback_refresh_after_resume,
        );
        std::mem::swap(&mut self.rollback_diff, &mut workspace.rollback_diff);
        std::mem::swap(
            &mut self.rollback_session_diff,
            &mut workspace.rollback_session_diff,
        );
        std::mem::swap(&mut self.rollback_error, &mut workspace.rollback_error);
        std::mem::swap(&mut self.workspace_move, &mut workspace.workspace_move);
        std::mem::swap(
            &mut self.workspace_move_draft,
            &mut workspace.workspace_move_draft,
        );
        std::mem::swap(&mut self.pending_clarify, &mut workspace.pending_clarify);
        std::mem::swap(
            &mut self.pending_clarifies,
            &mut workspace.pending_clarifies,
        );
        std::mem::swap(&mut self.clarify_drafts, &mut workspace.clarify_drafts);
        std::mem::swap(
            &mut self.settled_clarify_ids,
            &mut workspace.settled_clarify_ids,
        );
        std::mem::swap(&mut self.active_sessions, &mut workspace.active_sessions);
        std::mem::swap(&mut self.current_active, &mut workspace.current_active);
        std::mem::swap(
            &mut self.active_session_items,
            &mut workspace.active_session_items,
        );
        std::mem::swap(
            &mut self.session_activate_unavailable,
            &mut workspace.session_activate_unavailable,
        );
        std::mem::swap(&mut self.session_search, &mut workspace.session_search);
        std::mem::swap(
            &mut self.session_search_hits,
            &mut workspace.session_search_hits,
        );
        std::mem::swap(
            &mut self.session_search_loading,
            &mut workspace.session_search_loading,
        );
        std::mem::swap(
            &mut self.session_search_error,
            &mut workspace.session_search_error,
        );
        std::mem::swap(
            &mut self.session_search_remote_query,
            &mut workspace.session_search_remote_query,
        );
        std::mem::swap(
            &mut self.transcript_search_open,
            &mut workspace.transcript_search_open,
        );
        std::mem::swap(
            &mut self.transcript_search,
            &mut workspace.transcript_search,
        );
        std::mem::swap(
            &mut self.transcript_search_hits,
            &mut workspace.transcript_search_hits,
        );
        std::mem::swap(
            &mut self.transcript_search_index,
            &mut workspace.transcript_search_index,
        );
        std::mem::swap(&mut self.rename_open, &mut workspace.rename_open);
        std::mem::swap(&mut self.rename_draft, &mut workspace.rename_draft);
        std::mem::swap(&mut self.confirm_delete, &mut workspace.confirm_delete);
        std::mem::swap(
            &mut self.session_menu_open,
            &mut workspace.session_menu_open,
        );
        std::mem::swap(&mut self.active_model, &mut workspace.active_model);
        std::mem::swap(&mut self.preferred_model, &mut workspace.preferred_model);
        std::mem::swap(&mut self.pending_model, &mut workspace.pending_model);
        std::mem::swap(
            &mut self.pending_model_confirmation,
            &mut workspace.pending_model_confirmation,
        );
        std::mem::swap(&mut self.reasoning_effort, &mut workspace.reasoning_effort);
        std::mem::swap(
            &mut self.reasoning_effort_wire,
            &mut workspace.reasoning_effort_wire,
        );
        std::mem::swap(&mut self.fast_mode, &mut workspace.fast_mode);
        std::mem::swap(&mut self.service_tier, &mut workspace.service_tier);
        std::mem::swap(
            &mut self.model_picker_open,
            &mut workspace.model_picker_open,
        );
        std::mem::swap(
            &mut self.model_options_open,
            &mut workspace.model_options_open,
        );
        std::mem::swap(&mut self.model_search, &mut workspace.model_search);
        std::mem::swap(
            &mut self.model_option_busy,
            &mut workspace.model_option_busy,
        );
        std::mem::swap(&mut self.attachments, &mut workspace.attachments);
        std::mem::swap(&mut self.editing, &mut workspace.editing);
        std::mem::swap(&mut self.last_event_seq, &mut workspace.last_event_seq);
        std::mem::swap(&mut self.replay_epoch, &mut workspace.replay_epoch);
        std::mem::swap(&mut self.replay_seq, &mut workspace.replay_seq);
        std::mem::swap(&mut self.buffering_events, &mut workspace.buffering_events);
        std::mem::swap(&mut self.buffered_events, &mut workspace.buffered_events);
        std::mem::swap(
            &mut self.replay_gap_pending,
            &mut workspace.replay_gap_pending,
        );
        std::mem::swap(
            &mut self.replay_gap_refreshes,
            &mut workspace.replay_gap_refreshes,
        );
        std::mem::swap(&mut self.applying_replay, &mut workspace.applying_replay);
        std::mem::swap(
            &mut self.own_prompt_pending,
            &mut workspace.own_prompt_pending,
        );
        std::mem::swap(&mut self.external_turn, &mut workspace.external_turn);
        std::mem::swap(
            &mut self.external_turn_insert_at,
            &mut workspace.external_turn_insert_at,
        );
        std::mem::swap(&mut self.error, &mut workspace.error);
        std::mem::swap(&mut self.note, &mut workspace.note);
        std::mem::swap(&mut self.pending_resume, &mut workspace.pending_resume);
        std::mem::swap(
            &mut self.transcript_refresh_seq,
            &mut workspace.transcript_refresh_seq,
        );
        std::mem::swap(
            &mut self.tool_action_preview_seq,
            &mut workspace.tool_action_preview_seq,
        );
    }

    fn start_routed_notice_bridge(&mut self) {
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let Some(receiver) = self.routed_notices.take() else {
            return;
        };
        let _ = rune::task::serve("hermes routed notices", receiver, move |routed| {
            let bridge = handle.clone();
            let tool_event = matches!(
                &routed.notice,
                Notice::Event(event)
                    if matches!(
                        event.kind.as_str(),
                        "tool.start"
                            | "tool.progress"
                            | "tool.complete"
                            | "reasoning.delta"
                            | "reasoning.available"
                            | "message.delta"
                            | "message.complete"
                    )
            );
            bridge.update(move |s, tx| {
                if s.dispatch_routed_notice(routed) {
                    if tool_event {
                        tx.animated();
                    } else {
                        tx.instant();
                    }
                }
            });
            ControlFlow::Continue(())
        });
    }

    /// Route one registry-tagged notice by `(key, instance)`: current active profile gets it in
    /// the live UI, other profiles get it in their saved workspace without switching the view,
    /// and notices from a stale socket instance are dropped.
    pub(crate) fn dispatch_routed_notice(&mut self, routed: RoutedNotice) -> bool {
        let current = self.connections.info(&routed.key).map(|info| info.instance);
        if current != Some(routed.instance) {
            return false;
        }
        let active = self.connection_key.as_deref() == Some(routed.key.as_str())
            || (self.connection_key.is_none() && routed.profile == self.profile);
        if active {
            if self.connection_key.as_deref() == Some(routed.key.as_str()) {
                self.connection_instance = Some(routed.instance);
            }
            self.handle_notice(routed.notice);
            return true;
        }
        let key = routed.key.clone();
        let profile = routed.profile.clone();
        let instance = routed.instance;
        if let Notice::Closed { reason, .. } = &routed.notice {
            if let Some(workspace) = self.profile_workspaces.get_mut(&profile) {
                workspace.note = Some(format!("Connection lost: {}", clip(reason, 160)));
            }
            return false;
        }
        let mut workspace = self.profile_workspaces.remove(&profile).unwrap_or_default();
        workspace.connection_key = Some(key.clone());
        workspace.connection_instance = Some(instance);

        let mut active_fields = ProfileWorkspace::default();
        self.swap_profile_workspace(&mut active_fields);
        self.swap_profile_workspace(&mut workspace);

        let active_profile = std::mem::replace(&mut self.profile, profile.clone());
        let active_key = self.connection_key.take();
        let active_instance = self.connection_instance.take();
        let active_client = self.client.take();
        let active_handle = self.handle.take();
        self.connection_key = Some(key.clone());
        self.connection_instance = Some(instance);
        self.client = self.connections.client(&key);
        self.suppress_side_effects = true;
        self.handle_notice(routed.notice);
        self.suppress_side_effects = false;
        self.handle = active_handle;
        self.client = active_client;
        self.connection_key = active_key;
        self.connection_instance = active_instance;
        self.profile = active_profile;

        self.swap_profile_workspace(&mut workspace);
        self.swap_profile_workspace(&mut active_fields);
        workspace.connection_key = Some(key);
        workspace.connection_instance = Some(instance);
        self.profile_workspaces.insert(profile, workspace);
        true
    }

    fn switch_profile_state(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let previous_connection_key = self.connection_key.clone();
        let previous_instance = self.connection_instance;
        if !self.profile.is_empty() {
            let mut previous = ProfileWorkspace::default();
            self.swap_profile_workspace(&mut previous);
            previous.connection_key = previous_connection_key.clone();
            previous.connection_instance = previous_instance;
            self.profile_workspaces
                .insert(self.profile.clone(), previous);
        }
        self.history_seq = self.history_seq.wrapping_add(1);
        self.replay_gap_refreshes = 0;
        self.profile = name.to_owned();
        self.profile_picker_open = false;
        self.selected = None;
        self.runtime_session = None;
        self.execution_generation = None;
        self.session_revision = None;
        self.title = "New chat".to_owned();
        self.timeline = Timeline::new();
        self.reset_transcript_render_window();
        self.stream_reveal.clear();
        self.image_viewer = None;
        self.diagram_viewer = None;
        self.pending_approval = None;
        self.clear_clarify_prompts();
        self.reset_queue_state();
        self.reset_session_insights();
        self.pending_resume = false;
        self.busy = false;
        self.can_stop = false;
        self.loading_history = false;
        self.loading_more_sessions = false;
        self.session_archive_view = false;
        self.archived_sessions.clear();
        self.archived_sessions_total = 0;
        self.archived_sessions_loading = false;
        self.archived_sessions_loading_more = false;
        self.archived_sessions_error = None;
        self.archived_sessions_seq = self.archived_sessions_seq.wrapping_add(1);
        self.confirm_restore_session = None;
        self.restoring_archived = None;
        self.pending_branch_message = None;
        self.branch_busy = false;
        self.model_providers.clear();
        self.model_catalog_loading = false;
        self.default_model = None;
        self.active_model = None;
        self.preferred_model = None;
        self.pending_model = None;
        self.recent_models.clear();
        self.model_picker_open = false;
        self.model_options_open = false;
        self.model_search.clear();
        self.reasoning_effort.clear();
        self.reasoning_effort_wire.clear();
        self.fast_mode = false;
        self.service_tier.clear();
        self.attachments.clear();
        self.editing = None;
        self.session_search.clear();
        self.rename_open = false;
        self.confirm_delete = None;
        self.session_menu_open = false;
        self.agents_open = false;
        self.agent_dialog = AgentDialog::None;
        self.agent_dialog_target = None;
        self.agent_manage_busy = false;
        self.agent_busy = false;
        self.agent_soul_busy = false;
        self.agent_model_busy = false;
        self.agent_describe = None;
        self.agent_describe_for = None;
        self.agent_describe_loading = false;
        self.agent_describe_seq = self.agent_describe_seq.wrapping_add(1);
        self.agent_soul_draft = TextEdit::new("");
        self.agent_soul_baseline.clear();
        self.agent_soul_seq = self.agent_soul_seq.wrapping_add(1);
        self.agent_description_draft = TextEdit::new("");
        self.agent_description_baseline.clear();
        self.agent_description_busy = false;
        self.agent_description_seq = self.agent_description_seq.wrapping_add(1);
        self.clear_agent_capability_drafts();
        self.agent_capabilities_busy = false;
        self.agent_capabilities_seq = self.agent_capabilities_seq.wrapping_add(1);
        self.reset_agent_config();
        self.agent_model_providers.clear();
        self.agent_model_loading = false;
        self.agent_model_seq = self.agent_model_seq.wrapping_add(1);
        self.agent_manage_seq = self.agent_manage_seq.wrapping_add(1);
        self.pending_agent_model_confirmation = None;
        self.expanded_tool_groups.clear();
        self.expanded_tool_actions.clear();
        self.thought_expansion.clear();
        self.stream_reveal.clear();
        self.image_viewer = None;
        self.diagram_viewer = None;
        self.image_context_menu = None;
        self.clear_tool_action_preview();
        self.reset_event_replay();
        self.sessions.clear();
        self.sessions_total = 0;
        self.auto_selected = false;
        self.loading_initial_chat = !self.demo;
        self.error = None;
        self.note = Some(format!("Switched to {}", self.profile_label()));
        if let Some(mut saved) = self.profile_workspaces.remove(name) {
            self.swap_profile_workspace(&mut saved);
            self.connection_instance = saved.connection_instance;
            if self.note.is_none() {
                self.note = Some(format!("Switched to {}", self.profile_label()));
            }
            self.sync_media();
        } else {
            self.connection_instance = None;
        }
    }

    pub fn select_profile(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() || name == self.profile {
            self.profile_picker_open = false;
            return;
        }
        self.switch_profile_state(name);
        if let Some(key) = self.connection_key.clone() {
            if self.connections.rekey(&key, &self.profile, &self.profile) {
                self.connection_key = Some(self.profile.clone());
            } else if let Some(client) = self.connections.client(&self.profile) {
                // The target profile already owns a live connection. Switch to it and bump the
                // generation so notices still bridged from the previous profile are ignored.
                self.connections.remove(&key);
                self.connections.set_auto_reconnect(&self.profile, false);
                self.connect_gen += 1;
                self.connection_key = Some(self.profile.clone());
                self.client = Some(client);
            }
        }
        self.connection_instance = self
            .connection_key
            .as_deref()
            .and_then(|key| self.connections.info(key))
            .map(|info| info.instance);
        self.persist_preferences();
        if self.demo {
            self.sessions = demo_sessions();
            self.sessions_total = self.sessions.len() as i64;
            self.default_model = Some(ModelChoice {
                provider: "anthropic".to_owned(),
                provider_label: "Anthropic".to_owned(),
                model: "claude-sonnet-4.5".to_owned(),
            });
            self.reasoning_effort = "medium".to_owned();
            return;
        }
        if let Some(client) = &self.client {
            client.set_profile(Some(&self.profile));
        }
        self.fetch_model_defaults(false);
        self.refresh_sessions();
    }

    pub fn load_preferences(&mut self) {
        let prefs = crate::preferences::load();
        let previous = prefs.last_seen_version.clone();
        self.apply_preferences(prefs);
        let current = crate::updater::VERSION;
        if previous.as_deref().map(str::trim) != Some(current)
            && crate::changelog::release_notes(current).is_some()
        {
            self.show_whats_new_banner = true;
        }
        if previous.as_deref().map(str::trim) != Some(current) {
            self.last_seen_version = Some(current.to_owned());
            self.persist_preferences();
        }
    }

    pub fn apply_preferences(&mut self, prefs: crate::preferences::Preferences) {
        self.last_seen_version = prefs
            .last_seen_version
            .as_deref()
            .map(str::trim)
            .filter(|version| !version.is_empty())
            .map(str::to_owned);
        self.appearance = prefs.appearance;
        self.default_profile = prefs
            .default_profile
            .map(|profile| profile.trim().to_owned())
            .filter(|profile| !profile.is_empty());
        if let Some(profile) = prefs.active_profile
            && !profile.trim().is_empty()
        {
            self.profile = profile.trim().to_owned();
        } else if let Some(profile) = &self.default_profile {
            self.profile = profile.clone();
        }
        if let Some(saved) = prefs.preferred_model
            && !saved.provider.trim().is_empty()
            && !saved.model.trim().is_empty()
        {
            self.preferred_model = Some(ModelChoice {
                provider: saved.provider.trim().to_owned(),
                provider_label: saved.provider_label.trim().to_owned(),
                model: saved.model.trim().to_owned(),
            });
        }
        if let Some(effort) = prefs.reasoning_effort {
            self.reasoning_effort = normalize_effort(&effort);
        }
        if let Some(fast) = prefs.fast_mode {
            self.fast_mode = fast;
            self.service_tier = if fast { "priority" } else { "normal" }.to_owned();
        }
        self.tool_action_preview_mode = prefs.tool_action_preview;
        self.notification_sound = prefs.notification_sound;
        self.compact_keybindings = prefs.compact_keybindings;
        self.chat_width = prefs.chat_width;
        self.locale = prefs.locale;
        self.backup_encrypted = prefs.backup_encrypted;
        self.plugins_enabled = prefs.plugins_enabled;
        self.usage_alerts = prefs.usage_alerts;
        self.cloud_region = CloudAuthRegion::parse(&prefs.cloud_region).id().to_owned();
        self.keybindings = crate::keybindings::default_bindings();
        for (id, raw) in &prefs.keybindings {
            if let Some(action) = KeybindingAction::from_id(id) {
                let _ = crate::keybindings::rebind(&mut self.keybindings, action, raw);
            }
        }
        self.keybinding_editing = None;
        self.keybinding_draft = TextEdit::new("");
        self.keybinding_error = None;
        self.pinned_sessions = sanitize_pinned_sessions(prefs.pinned_sessions);
        self.saved_connections = prefs.connections.clone();
        self.active_connection_id = prefs.active_connection.clone();
        if let Some(active) = self
            .active_connection_id
            .as_deref()
            .and_then(|id| self.saved_connections.iter().find(|saved| saved.id == id))
            .cloned()
        {
            self.endpoint = self.endpoint_for_saved_connection(&active);
        }
        self.updater.set_auto_check_pref(prefs.auto_check);
    }

    fn keybinding_overrides(&self) -> BTreeMap<String, String> {
        let defaults = crate::keybindings::default_bindings();
        self.keybindings
            .iter()
            .filter(|(id, chord)| defaults.get(*id) != Some(*chord))
            .map(|(id, chord)| (id.clone(), chord.clone()))
            .collect()
    }

    #[cfg(test)]
    fn keybinding_override_count_for_tests(&self) -> usize {
        self.keybinding_overrides().len()
    }

    #[cfg(test)]
    pub(crate) fn build_preferences_for_tests(&self) -> crate::preferences::Preferences {
        self.build_preferences(false)
    }

    fn build_preferences(&self, include_last_seen: bool) -> crate::preferences::Preferences {
        let mut prefs = crate::preferences::Preferences::from_state(
            &self.profile,
            self.default_profile.as_deref(),
            self.appearance,
            self.preferred_model.as_ref(),
            &self.reasoning_effort,
            self.fast_mode,
            self.tool_action_preview_mode,
            self.updater.auto_check,
        );
        if include_last_seen {
            prefs.last_seen_version = self.last_seen_version.clone();
        }
        prefs.notification_sound = self.notification_sound;
        prefs.compact_keybindings = self.compact_keybindings;
        prefs.chat_width = self.chat_width;
        prefs.locale = self.locale.clone();
        prefs.backup_encrypted = self.backup_encrypted;
        prefs.plugins_enabled = self.plugins_enabled;
        prefs.usage_alerts = self.usage_alerts;
        prefs.cloud_region = self.cloud_region.clone();
        prefs.keybindings = self.keybinding_overrides();
        prefs.connections = self.saved_connections.clone();
        prefs.active_connection = self.active_connection_id.clone();
        prefs.pinned_sessions = self.pinned_sessions.clone();
        prefs
    }

    fn persist_preferences(&self) {
        // Demo fixtures never touch the user's real preferences file.
        if self.demo {
            return;
        }
        let prefs = self.build_preferences(true);
        let _ = crate::preferences::save(&prefs);
    }

    /// Start the background updater once the window, preferences and handle are ready.
    pub fn start_updater(&mut self) {
        if self.updater.started() {
            return;
        }
        let Some(waker) = self.app_waker.clone() else {
            return;
        };
        self.updater.start(self.handle.clone(), waker, self.demo);
    }

    /// Poll the updater from the UI thread; returns `(ui_changed, quit_for_update)`.
    pub fn poll_updater(&mut self) -> (bool, bool) {
        self.updater.poll()
    }

    pub fn check_for_updates(&mut self) {
        self.updater.check_now();
    }

    pub fn install_update(&mut self) {
        self.updater.install_now();
    }

    pub fn dismiss_update_prompt(&mut self) {
        self.updater.dismiss_prompt();
    }

    /// Open the Settings › Updates changelog view (also dismisses the one-time What's new banner).
    pub fn open_changelog(&mut self) {
        self.show_whats_new_banner = false;
        if !self.settings_open {
            self.toggle_settings();
        }
        self.set_settings_section(SettingsSection::Updates);
    }

    pub fn dismiss_whats_new(&mut self) {
        self.show_whats_new_banner = false;
    }

    pub fn set_auto_check_updates(&mut self, enabled: bool) {
        self.updater.set_auto_check_pref(enabled);
        self.persist_preferences();
    }

    pub fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.profile_picker_open = false;
            self.model_picker_open = false;
            self.model_options_open = false;
            self.session_menu_open = false;
            self.agents_open = false;
            self.settings_section = SettingsSection::default();
            self.settings_search = TextEdit::new("");
            self.sync_connection_headers_draft();
            self.settings_model_open = false;
            self.settings_model_search = TextEdit::new("");
        } else {
            self.settings_search = TextEdit::new("");
            self.settings_model_open = false;
            self.settings_model_search = TextEdit::new("");
        }
    }

    pub fn close_settings(&mut self) {
        self.settings_open = false;
        self.settings_search = TextEdit::new("");
        self.settings_model_open = false;
        self.settings_model_search = TextEdit::new("");
    }

    /// Select an operational module in the Settings → Operations view and load its read model.
    pub fn select_operations_module(&mut self, module: OperationalModule) {
        self.operations_module = module;
        self.refresh_operations_module();
    }

    /// Fetch the selected operational module through the guarded `request_operation` helper.
    pub fn refresh_operations_module(&mut self) {
        let module = self.operations_module;
        if self.demo {
            self.operations_loading = false;
            self.operations_error = None;
            self.operations_data = Some(json!({
                "module": module.id(),
                "demo": true,
                "status": "fixture"
            }));
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.operations_error =
                Some("Connect to a gateway to load operational modules.".to_owned());
            return;
        };
        self.operations_seq = self.operations_seq.wrapping_add(1);
        let seq = self.operations_seq;
        let generation = self.connect_gen;
        self.operations_loading = true;
        self.operations_error = None;
        self.operations_data = None;
        let method = module.primary_method();
        let _ = rune::task::spawn("hermes operational module", move || {
            let result = request_operation(&client, module, method, json!({}));
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.operations_seq != seq {
                    return;
                }
                s.operations_loading = false;
                match result {
                    Ok(mut value) => {
                        redact_operation_value(&mut value);
                        s.operations_data = Some(value);
                        s.operations_error = None;
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.operations_data = None;
                        s.operations_error = Some(format!(
                            "This gateway does not provide the `{method}` operational method."
                        ));
                    }
                    Err(error) => {
                        s.operations_data = None;
                        s.operations_error = Some(format!(
                            "Could not load {}: {}",
                            module.title(),
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn set_settings_section(&mut self, section: SettingsSection) {
        self.settings_section = section;
        self.settings_model_open = false;
        self.settings_model_search = TextEdit::new("");
        if section == SettingsSection::Connection {
            self.sync_connection_headers_draft();
        }
        if section == SettingsSection::Operations
            && self.operations_data.is_none()
            && !self.operations_loading
        {
            self.refresh_operations_module();
        }
        if section == SettingsSection::Billing
            && self.billing_data.is_none()
            && !self.billing_loading
        {
            self.refresh_billing_page();
        }
        if section == SettingsSection::System && self.system_data.is_none() && !self.system_loading
        {
            self.refresh_system_page();
        }
    }

    /// Active profile connection key, falling back to a live entry under the profile name.
    fn active_connection_key(&self) -> Option<String> {
        self.connection_key.clone().or_else(|| {
            self.connections
                .contains(&self.profile)
                .then(|| self.profile.clone())
        })
    }

    /// Route stored in the registry for the active connection (no parallel State copies).
    fn active_route(&self) -> Option<ConnectionRoute> {
        let key = self.active_connection_key()?;
        self.connections.route(&key)
    }

    /// Route for a profile: its own live entry when present, otherwise the active gateway entry
    /// (multi-profile gateways scope REST by `profile_home`/query). Never reads `State.endpoint`.
    fn route_for_profile(&self, profile: &str) -> Option<ConnectionRoute> {
        if let Some(route) = self.connections.route(profile) {
            return Some(route);
        }
        self.active_route()
    }

    /// Media routes never borrow another profile's connection: use the item's own live entry or
    /// the active entry only when the item belongs to the active profile.
    fn route_for_media_profile(&self, profile: &str) -> Option<ConnectionRoute> {
        if let Some(route) = self.connections.route(profile) {
            return Some(route);
        }
        if profile == self.profile {
            self.active_route()
        } else {
            None
        }
    }

    /// Client for a profile: its own registry socket when present, else the active socket.
    fn client_for_profile(&self, profile: &str) -> Option<GatewayClient> {
        if let Some(client) = self.connections.client(profile) {
            return Some(client);
        }
        if let Some(key) = self.active_connection_key()
            && let Some(client) = self.connections.client(&key)
        {
            return Some(client);
        }
        if self.connections.is_empty() {
            self.client.clone()
        } else {
            None
        }
    }

    /// Safe REST origin of the active registry entry, if the gateway advertised one.
    pub fn api_origin(&self) -> Option<String> {
        let key = self.active_connection_key()?;
        self.connections.rest_origin(&key)
    }

    /// Endpoint describing the active connection: registry route first, then retained reconnect
    /// route, then the configured `State.endpoint`.
    fn active_endpoint(&self) -> Endpoint {
        if let Some(route) = self.active_route() {
            return route.endpoint().clone();
        }
        if let Some(key) = self.active_connection_key()
            && let Some(endpoint) = self.connections.endpoint_for(&key)
        {
            return endpoint;
        }
        self.endpoint.clone()
    }

    fn endpoint_headers(&self) -> BTreeMap<String, String> {
        match self.active_endpoint() {
            Endpoint::Remote { headers, .. } => headers,
            Endpoint::RemoteSignIn { session } => session.custom_headers(),
            Endpoint::LocalAttach { .. } => BTreeMap::new(),
        }
    }

    fn sync_connection_headers_draft(&mut self) {
        let mut text = String::new();
        for name in self.endpoint_headers().keys() {
            text.push_str(&format!("{name}: {HEADER_VALUE_MASK}\n"));
        }
        self.connection_headers_draft = TextEdit::new(text);
        self.connection_headers_error = None;
    }

    pub fn connection_headers_draft_mut(&mut self) -> &mut TextEdit {
        &mut self.connection_headers_draft
    }

    /// Parse `Name: value` lines from Settings → Connection, validate them, attach them to the
    /// active remote endpoint (memory only) and reconnect so both REST and the WS upgrade use
    /// them. Secrets typed here are never written to preferences.
    pub fn apply_connection_headers(&mut self) {
        let draft = self.connection_headers_draft.text.clone();
        let existing_headers = self.endpoint_headers();
        let mut raw = Vec::new();
        for (index, raw_line) in draft.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((name, value)) = line.split_once(':') else {
                self.connection_headers_error =
                    Some(format!("Expected `Name: value` on line {}.", index + 1));
                return;
            };
            let name = name.trim().to_owned();
            let value = value.trim();
            let value = if value == HEADER_VALUE_MASK {
                match existing_headers
                    .iter()
                    .find(|(header, _)| header.eq_ignore_ascii_case(&name))
                {
                    Some((_, stored)) => stored.clone(),
                    None => {
                        self.connection_headers_error = Some(format!(
                            "Request header `{name}` has no stored value to keep."
                        ));
                        return;
                    }
                }
            } else {
                value.to_owned()
            };
            raw.push((name, value));
        }
        let headers = match normalize_remote_headers(raw) {
            Ok(headers) => headers,
            Err(error) => {
                self.connection_headers_error = Some(friendly_error(&error));
                return;
            }
        };
        match self.active_endpoint() {
            Endpoint::Remote { .. } => {
                if let Endpoint::Remote {
                    headers: stored, ..
                } = &mut self.endpoint
                {
                    *stored = headers.clone();
                }
            }
            Endpoint::RemoteSignIn { session } => {
                if let Err(error) = session.set_headers(headers.clone()) {
                    self.connection_headers_error = Some(friendly_error(&error));
                    return;
                }
            }
            Endpoint::LocalAttach { .. } => {
                self.connection_headers_error =
                    Some("Custom request headers apply to remote gateways only.".to_owned());
                return;
            }
        }
        self.sync_connection_headers_draft();
        if self.selected.is_some() {
            self.pending_resume = true;
        }
        self.error = None;
        self.note = Some(format!(
            "Applied {} request header{} in memory; reconnecting…",
            headers.len(),
            if headers.len() == 1 { "" } else { "s" }
        ));
        self.start_connect();
    }

    pub fn toggle_settings_model_picker(&mut self) {
        if self.busy {
            return;
        }
        self.settings_model_open = !self.settings_model_open;
        self.settings_model_search = TextEdit::new("");
        if self.settings_model_open
            && !self.demo
            && self.model_providers.is_empty()
            && !self.model_catalog_loading
        {
            self.fetch_model_defaults(false);
        }
    }

    pub fn set_preferred_model_from_settings(&mut self, provider: &str, model: &str) {
        let provider = provider.trim();
        let model = model.trim();
        if provider.is_empty() || model.is_empty() {
            return;
        }
        let provider_label = provider_label_for(&self.model_providers, provider);
        let choice = ModelChoice {
            provider: provider.to_owned(),
            provider_label,
            model: model.to_owned(),
        };
        self.preferred_model = Some(choice.clone());
        if self.selected.is_none() && self.runtime_session.is_none() {
            self.pending_model = Some(choice.clone());
        }
        self.record_recent_model(&choice);
        self.settings_model_open = false;
        self.settings_model_search = TextEdit::new("");
        self.persist_preferences();
        self.note = Some(format!("Preferred model set to {}.", choice.label()));
    }

    pub fn set_default_reasoning_effort(&mut self, effort: &str) {
        let trimmed = effort.trim();
        self.reasoning_effort = if trimmed.is_empty() {
            String::new()
        } else {
            normalize_effort(trimmed)
        };
        self.reasoning_effort_wire.clear();
        self.persist_preferences();
        self.note = Some(format!(
            "Default reasoning effort set to {}.",
            effort_short_label(&resolved_effort(&self.reasoning_effort))
        ));
    }

    pub fn set_default_fast_mode(&mut self, fast: bool) {
        self.fast_mode = fast;
        self.service_tier = if fast { "priority" } else { "normal" }.to_owned();
        self.persist_preferences();
        self.note = Some(format!(
            "Default Fast mode {}.",
            if fast { "on" } else { "off" }
        ));
    }

    pub fn set_appearance(&mut self, appearance: Option<bool>) {
        self.appearance = appearance;
        self.persist_preferences();
    }

    pub fn zoom_in(&mut self) -> bool {
        let next = ZOOM_LEVELS
            .iter()
            .copied()
            .find(|level| *level > self.zoom + 0.005)
            .unwrap_or(*ZOOM_LEVELS.last().unwrap_or(&self.zoom));
        if (next - self.zoom).abs() < 0.005 {
            return false;
        }
        self.zoom = next;
        true
    }

    pub fn zoom_out(&mut self) -> bool {
        let next = ZOOM_LEVELS
            .iter()
            .rev()
            .copied()
            .find(|level| *level < self.zoom - 0.005)
            .unwrap_or(*ZOOM_LEVELS.first().unwrap_or(&self.zoom));
        if (next - self.zoom).abs() < 0.005 {
            return false;
        }
        self.zoom = next;
        true
    }

    pub fn reset_zoom(&mut self) -> bool {
        if (self.zoom - 1.0).abs() < 0.005 {
            return false;
        }
        self.zoom = 1.0;
        true
    }

    pub fn sidebar_width(&self) -> f32 {
        if self.sidebar_width.is_finite() {
            self.sidebar_width
                .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
        } else {
            SIDEBAR_DEFAULT_WIDTH
        }
    }

    /// Resize the left sidebar to `width` logical points, clamped to the pane's min/max range.
    /// Returns whether the stored width changed.
    pub fn set_sidebar_width(&mut self, width: f32) -> bool {
        if !width.is_finite() {
            return false;
        }
        let next = width.round().clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
        if (next - self.sidebar_width).abs() < f32::EPSILON {
            return false;
        }
        self.sidebar_width = next;
        true
    }

    pub fn left_sidebar_open(&self) -> bool {
        self.left_sidebar_open
    }

    pub fn toggle_left_sidebar(&mut self) {
        self.left_sidebar_open = !self.left_sidebar_open;
        self.image_context_menu = None;
    }

    pub fn right_sidebar_open(&self) -> bool {
        self.right_sidebar_open
    }

    pub fn right_sidebar_width(&self) -> f32 {
        if self.right_sidebar_width.is_finite() {
            self.right_sidebar_width.max(RIGHT_SIDEBAR_MIN_WIDTH)
        } else {
            RIGHT_SIDEBAR_DEFAULT_WIDTH
        }
    }

    /// Resize the right sidebar to `width` logical points, clamped only to the minimum pane
    /// width. The view limits it further so the main chat column keeps its minimum width.
    /// Returns whether the stored width changed.
    pub fn set_right_sidebar_width(&mut self, width: f32) -> bool {
        if !width.is_finite() {
            return false;
        }
        let next = width.round().max(RIGHT_SIDEBAR_MIN_WIDTH);
        if (next - self.right_sidebar_width).abs() < f32::EPSILON {
            return false;
        }
        self.right_sidebar_width = next;
        true
    }

    pub fn toggle_right_sidebar(&mut self) {
        self.right_sidebar_open = !self.right_sidebar_open;
        if self.right_sidebar_open {
            let last = self.right_sidebar_tabs.len().saturating_sub(1);
            if self.right_sidebar_active > last {
                self.right_sidebar_active = 0;
            }
            if !self.demo {
                self.refresh_session_insights();
            }
        }
        self.image_context_menu = None;
    }

    pub fn close_right_sidebar(&mut self) {
        self.right_sidebar_open = false;
    }

    pub fn right_sidebar_tabs(&self) -> &[RightSidebarTab] {
        &self.right_sidebar_tabs
    }

    pub fn right_sidebar_active(&self) -> usize {
        self.right_sidebar_active
            .min(self.right_sidebar_tabs.len().saturating_sub(1))
    }

    pub fn select_right_sidebar_tab(&mut self, index: usize) {
        if index < self.right_sidebar_tabs.len() {
            self.right_sidebar_active = index;
        }
    }

    /// Close a closable (image) tab and keep the active selection on a valid neighbour.
    pub fn close_right_sidebar_tab(&mut self, index: usize) -> bool {
        if index == 0
            || index >= self.right_sidebar_tabs.len()
            || !matches!(
                self.right_sidebar_tabs[index],
                RightSidebarTab::Image { .. } | RightSidebarTab::Diagram { .. }
            )
        {
            return false;
        }
        self.right_sidebar_tabs.remove(index);
        let last = self.right_sidebar_tabs.len().saturating_sub(1);
        if self.right_sidebar_active > index {
            self.right_sidebar_active -= 1;
        } else if self.right_sidebar_active == index {
            self.right_sidebar_active = index.saturating_sub(1);
        }
        self.right_sidebar_active = self.right_sidebar_active.min(last);
        self.image_context_menu = None;
        true
    }

    /// Add (or focus, when the same image is already open) an image tab in the right sidebar and
    /// open the sidebar. Returns the active tab index.
    pub fn add_right_sidebar_image(&mut self, source: impl Into<String>) -> usize {
        let source = crate::media::normalize_source(&source.into());
        let session_id = self
            .selected
            .clone()
            .or_else(|| self.runtime_session.clone());
        let profile = self.profile.clone();
        if let Some(index) = self.right_sidebar_tabs.iter().position(|tab| {
            matches!(
                tab,
                RightSidebarTab::Image {
                    source: open,
                    session_id: open_session,
                    profile: open_profile,
                    ..
                } if open == &source
                    && open_session == &session_id
                    && open_profile == &profile
            )
        }) {
            self.right_sidebar_open = true;
            self.right_sidebar_active = index;
            self.image_context_menu = None;
            self.sync_media();
            return index;
        }
        let id = self.next_right_sidebar_tab_id;
        self.next_right_sidebar_tab_id = self.next_right_sidebar_tab_id.wrapping_add(1);
        self.right_sidebar_tabs.push(RightSidebarTab::Image {
            id,
            source,
            session_id,
            profile,
        });
        self.right_sidebar_active = self.right_sidebar_tabs.len() - 1;
        self.right_sidebar_open = true;
        self.image_context_menu = None;
        self.sync_media();
        self.right_sidebar_active
    }

    pub fn open_image_context_menu(
        &mut self,
        source: impl Into<String>,
        matched: impl Into<String>,
    ) {
        self.image_context_menu = Some(ImageContextMenu {
            source: source.into(),
            matched: matched.into(),
            diagram: false,
        });
        self.model_picker_open = false;
        self.model_options_open = false;
        self.profile_picker_open = false;
        self.session_menu_open = false;
    }

    pub fn open_diagram_context_menu(
        &mut self,
        source: impl Into<String>,
        matched: impl Into<String>,
    ) {
        self.image_context_menu = Some(ImageContextMenu {
            source: source.into(),
            matched: matched.into(),
            diagram: true,
        });
        self.model_picker_open = false;
        self.model_options_open = false;
        self.profile_picker_open = false;
        self.session_menu_open = false;
    }

    pub fn close_image_context_menu(&mut self) {
        self.image_context_menu = None;
    }

    /// Act on the context menu's "Show in sidebar" item.
    pub fn show_context_image_in_sidebar(&mut self) -> bool {
        let Some(menu) = self.image_context_menu.take() else {
            return false;
        };
        if menu.diagram {
            self.add_right_sidebar_diagram(menu.source);
        } else {
            self.add_right_sidebar_image(menu.source);
        }
        true
    }

    /// Add (or focus) a Mermaid diagram tab in the right sidebar; the tab stores only source.
    pub fn add_right_sidebar_diagram(&mut self, source: impl Into<String>) -> usize {
        let source = source.into();
        if let Some(index) = self.right_sidebar_tabs.iter().position(
            |tab| matches!(tab, RightSidebarTab::Diagram { source: open, .. } if open == &source),
        ) {
            self.right_sidebar_open = true;
            self.right_sidebar_active = index;
            self.image_context_menu = None;
            return index;
        }
        let id = self.next_right_sidebar_tab_id;
        self.next_right_sidebar_tab_id = self.next_right_sidebar_tab_id.wrapping_add(1);
        self.right_sidebar_tabs
            .push(RightSidebarTab::Diagram { id, source });
        self.right_sidebar_active = self.right_sidebar_tabs.len() - 1;
        self.right_sidebar_open = true;
        self.image_context_menu = None;
        self.right_sidebar_active
    }

    pub fn set_tool_action_preview_mode(&mut self, mode: ToolActionPreview) {
        self.tool_action_preview_mode = mode;
        self.persist_preferences();
    }

    pub fn clear_model_preferences(&mut self) {
        self.preferred_model = None;
        self.pending_model = None;
        self.reasoning_effort.clear();
        self.reasoning_effort_wire.clear();
        self.fast_mode = false;
        self.service_tier.clear();
        self.persist_preferences();
        self.note = Some("Model preferences cleared; using profile defaults.".to_owned());
    }

    pub fn clear_media_cache(&mut self) {
        let items = self.media.len();
        self.media = crate::media::MediaStore::default();
        self.media_players.clear();
        self.sync_media();
        self.note = Some(format!("Cleared {items} cached media item(s)."));
    }

    pub fn set_notification_sound(&mut self, enabled: bool) {
        self.notification_sound = enabled;
        self.persist_preferences();
    }

    pub fn set_compact_keybindings(&mut self, enabled: bool) {
        self.compact_keybindings = enabled;
        self.persist_preferences();
    }

    pub fn set_chat_width(&mut self, width: ChatWidth) {
        if self.chat_width == width {
            return;
        }
        self.chat_width = width;
        self.persist_preferences();
        self.note = Some(format!("Chat panel width: {}", width.label()));
    }

    pub fn keybinding_chord(&self, action: KeybindingAction) -> String {
        self.keybindings
            .get(action.id())
            .cloned()
            .unwrap_or_else(|| action.default_chord().to_owned())
    }

    pub fn begin_keybinding_edit(&mut self, action: KeybindingAction) {
        self.keybinding_editing = Some(action);
        self.keybinding_draft = TextEdit::new(self.keybinding_chord(action));
        self.keybinding_error = None;
        self.keybinding_status = None;
    }

    pub fn cancel_keybinding_edit(&mut self) {
        self.keybinding_editing = None;
        self.keybinding_draft = TextEdit::new("");
        self.keybinding_error = None;
    }

    pub fn apply_keybinding_edit(&mut self) {
        let Some(action) = self.keybinding_editing else {
            return;
        };
        match crate::keybindings::rebind(&mut self.keybindings, action, &self.keybinding_draft.text)
        {
            Ok(chord) => {
                self.keybinding_editing = None;
                self.keybinding_draft = TextEdit::new("");
                self.keybinding_error = None;
                self.keybinding_status = Some(format!("{} → {chord}", action.title()));
                self.persist_preferences();
            }
            Err(error) => {
                self.keybinding_error = Some(error);
            }
        }
    }

    pub fn reset_keybinding(&mut self, action: KeybindingAction) {
        let default = crate::keybindings::default_bindings()
            .get(action.id())
            .cloned()
            .unwrap_or_else(|| action.default_chord().to_owned());
        self.keybindings
            .insert(action.id().to_owned(), default.clone());
        if self.keybinding_editing == Some(action) {
            self.keybinding_editing = None;
            self.keybinding_draft = TextEdit::new("");
        }
        self.keybinding_error = None;
        self.keybinding_status = Some(format!("{} reset to {default}", action.title()));
        self.persist_preferences();
    }

    pub fn reset_all_keybindings(&mut self) {
        self.keybindings = crate::keybindings::default_bindings();
        self.keybinding_editing = None;
        self.keybinding_draft = TextEdit::new("");
        self.keybinding_error = None;
        self.keybinding_status = Some("All shortcuts reset to defaults.".to_owned());
        self.persist_preferences();
    }

    pub fn keybinding_action_for_event(&self, event: &rune::KeyEvent) -> Option<KeybindingAction> {
        KeybindingAction::ALL.into_iter().find(|action| {
            crate::keybindings::KeyChord::parse(&self.keybinding_chord(*action))
                .is_ok_and(|chord| chord.matches_event(event))
        })
    }

    /// Live shortcut capture for the keybinding editor: records the normalized chord from a real
    /// KeyEvent into the draft instead of dispatching the shortcut.
    pub fn capture_keybinding_event(&mut self, event: &rune::KeyEvent) -> bool {
        if self.keybinding_editing.is_none() {
            return false;
        }
        match crate::keybindings::chord_from_event(event) {
            Some(chord) => {
                self.keybinding_draft = TextEdit::new(chord.clone());
                self.keybinding_error = None;
                self.keybinding_status = Some(format!(
                    "Captured `{chord}`; save to apply or press another chord."
                ));
            }
            None => {
                self.keybinding_draft = TextEdit::new("");
                self.keybinding_error =
                    Some("Press a modifier (cmd/ctrl, alt, shift or super) plus a key.".to_owned());
                self.keybinding_status = None;
            }
        }
        true
    }

    pub fn export_encrypted_backup(&mut self) {
        let path = self.backup_path_draft.text.trim().to_owned();
        let passphrase = self.backup_passphrase_draft.text.clone();
        self.backup_passphrase_draft = TextEdit::new("").secure();
        if path.is_empty() {
            self.backup_status = None;
            self.backup_error = Some("Enter a backup file path.".to_owned());
            return;
        }
        let prefs = self.build_preferences(false);
        let mut passphrase = passphrase;
        let result = crate::backup::encrypt_preferences(&prefs, &passphrase).and_then(|envelope| {
            std::fs::write(&path, envelope)
                .map_err(|error| format!("Could not write backup: {error}"))
        });
        passphrase.clear();
        match result {
            Ok(()) => {
                self.backup_error = None;
                self.backup_status = Some(format!("Encrypted backup exported to {path}"));
                self.note = self.backup_status.clone();
            }
            Err(error) => {
                self.backup_status = None;
                self.backup_error = Some(error.clone());
                self.error = Some(error);
            }
        }
    }

    pub fn import_encrypted_backup(&mut self) {
        let path = self.backup_path_draft.text.trim().to_owned();
        let passphrase = self.backup_passphrase_draft.text.clone();
        self.backup_passphrase_draft = TextEdit::new("").secure();
        if path.is_empty() {
            self.backup_status = None;
            self.backup_error = Some("Enter a backup file path.".to_owned());
            return;
        }
        let mut passphrase = passphrase;
        let result = std::fs::read_to_string(&path)
            .map_err(|error| format!("Could not read backup: {error}"))
            .and_then(|text| crate::backup::decrypt_preferences(&text, &passphrase));
        passphrase.clear();
        match result {
            Ok(prefs) => {
                self.apply_preferences(prefs);
                self.persist_preferences();
                self.backup_error = None;
                self.backup_status = Some(format!("Encrypted backup imported from {path}"));
                self.note = self.backup_status.clone();
            }
            Err(error) => {
                self.backup_status = None;
                self.backup_error = Some(error.clone());
                self.error = Some(error);
            }
        }
    }

    pub fn rotate_backup_passphrase(&mut self) {
        let path = self.backup_path_draft.text.trim().to_owned();
        let old_passphrase = self.backup_passphrase_draft.text.clone();
        let new_passphrase = self.backup_new_passphrase_draft.text.clone();
        self.backup_passphrase_draft = TextEdit::new("").secure();
        self.backup_new_passphrase_draft = TextEdit::new("").secure();
        if path.is_empty() {
            self.backup_status = None;
            self.backup_error = Some("Enter a backup file path.".to_owned());
            return;
        }
        let result = std::fs::read_to_string(&path)
            .map_err(|error| format!("Could not read backup: {error}"))
            .and_then(|text| crate::backup::rewrap_backup(&text, &old_passphrase, &new_passphrase))
            .and_then(|rotated| {
                let temp = format!("{path}.tmp-{}", std::process::id());
                std::fs::write(&temp, rotated)
                    .map_err(|error| format!("Could not write rotated backup: {error}"))?;
                std::fs::rename(&temp, &path)
                    .map_err(|error| format!("Could not replace backup: {error}"))
            });
        let mut old_passphrase = old_passphrase;
        let mut new_passphrase = new_passphrase;
        old_passphrase.clear();
        new_passphrase.clear();
        match result {
            Ok(()) => {
                self.backup_error = None;
                self.backup_status = Some(format!(
                    "Backup passphrase rotated for {path}; new salt and nonce written."
                ));
                self.note = self.backup_status.clone();
            }
            Err(error) => {
                self.backup_status = None;
                self.backup_error = Some(error.clone());
                self.error = Some(error);
            }
        }
    }

    fn refresh_operational_page(
        &mut self,
        module: OperationalModule,
        requests: &'static [(OperationalModule, &'static str)],
    ) {
        let is_billing = module == OperationalModule::UsageBilling;
        if self.demo {
            let fixture = if is_billing {
                json!({
                    "usage.summary": {
                        "input_tokens": 182400,
                        "output_tokens": 42100,
                        "total_tokens": 224500,
                        "cost_usd": 1.87,
                        "period": "this month"
                    },
                    "billing.status": {
                        "plan": "plus",
                        "credits_remaining_usd": 12.45,
                        "renewal": "2027-01-01"
                    }
                })
            } else {
                json!({
                    "runtime.describe": {
                        "version": "0.2.0-beta.1",
                        "protocol": 1,
                        "status": "ready",
                        "gateway": "local mock"
                    },
                    "logs.list": {
                        "entries": 3,
                        "level": "info",
                        "last_message": "gateway ready"
                    }
                })
            };
            if is_billing {
                self.billing_loading = false;
                self.billing_error = None;
                self.billing_data = Some(fixture);
            } else {
                self.system_loading = false;
                self.system_error = None;
                self.system_data = Some(fixture);
            }
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            let message = "Connect to a gateway to load this page.".to_owned();
            if is_billing {
                self.billing_loading = false;
                self.billing_error = Some(message);
                self.billing_data = None;
            } else {
                self.system_loading = false;
                self.system_error = Some(message);
                self.system_data = None;
            }
            return;
        };
        let generation = self.connect_gen;
        if is_billing {
            self.billing_seq = self.billing_seq.wrapping_add(1);
            let seq = self.billing_seq;
            self.billing_loading = true;
            self.billing_error = None;
            self.billing_data = None;
            let _ = rune::task::spawn("hermes billing page", move || {
                let result = collect_operation_requests(&client, requests);
                handle.update(move |s, tx| {
                    if s.connect_gen != generation || s.billing_seq != seq {
                        return;
                    }
                    s.billing_loading = false;
                    match result {
                        Ok(value) => {
                            s.billing_data = Some(value);
                            s.billing_error = None;
                        }
                        Err(error) => {
                            s.billing_data = None;
                            s.billing_error = Some(format!(
                                "Could not load billing details: {}",
                                friendly_error(&error)
                            ));
                        }
                    }
                    tx.instant();
                });
            });
        } else {
            self.system_seq = self.system_seq.wrapping_add(1);
            let seq = self.system_seq;
            self.system_loading = true;
            self.system_error = None;
            self.system_data = None;
            let _ = rune::task::spawn("hermes system page", move || {
                let result = collect_operation_requests(&client, requests);
                handle.update(move |s, tx| {
                    if s.connect_gen != generation || s.system_seq != seq {
                        return;
                    }
                    s.system_loading = false;
                    match result {
                        Ok(value) => {
                            s.system_data = Some(value);
                            s.system_error = None;
                        }
                        Err(error) => {
                            s.system_data = None;
                            s.system_error = Some(format!(
                                "Could not load system details: {}",
                                friendly_error(&error)
                            ));
                        }
                    }
                    tx.instant();
                });
            });
        }
    }

    pub fn refresh_billing_page(&mut self) {
        self.refresh_operational_page(
            OperationalModule::UsageBilling,
            &[
                (OperationalModule::UsageBilling, "usage.summary"),
                (OperationalModule::UsageBilling, "billing.status"),
                (OperationalModule::UsageBilling, "subscription.status"),
            ],
        );
    }

    pub fn refresh_system_page(&mut self) {
        self.refresh_operational_page(
            OperationalModule::Capabilities,
            &[
                (OperationalModule::Capabilities, "runtime.describe"),
                (OperationalModule::Logs, "logs.list"),
                (OperationalModule::Starmap, "starmap.get"),
            ],
        );
    }

    pub fn set_locale(&mut self, locale: &str) {
        self.locale = match locale.trim() {
            "en" => "en",
            "pl" => "pl",
            _ => "system",
        }
        .to_owned();
        self.persist_preferences();
    }

    pub fn set_backup_encrypted(&mut self, enabled: bool) {
        self.backup_encrypted = enabled;
        self.persist_preferences();
    }

    pub fn set_plugins_enabled(&mut self, enabled: bool) {
        self.plugins_enabled = enabled;
        self.persist_preferences();
    }

    pub fn set_usage_alerts(&mut self, enabled: bool) {
        self.usage_alerts = enabled;
        self.persist_preferences();
    }

    /// Select the cloud/portal endpoint used by device-code sign-in and persist only its safe id.
    pub fn set_signin_cloud_region(&mut self, region: &str) {
        if self
            .sign_in
            .as_ref()
            .is_some_and(|sign_in| sign_in.submitting)
        {
            return;
        }
        let id = CloudAuthRegion::parse(region).id().to_owned();
        self.cloud_region = id.clone();
        if let Some(sign_in) = self.sign_in.as_mut() {
            sign_in.cloud_region = id;
            sign_in.device_login = None;
            sign_in.error = None;
        }
        self.persist_preferences();
    }

    pub fn reset_saved_preferences(&mut self) {
        if !self.demo {
            let _ = crate::preferences::clear();
        }
        self.preferred_model = None;
        self.reasoning_effort.clear();
        self.reasoning_effort_wire.clear();
        self.fast_mode = false;
        self.service_tier.clear();
        self.appearance = None;
        self.tool_action_preview_mode = ToolActionPreview::default();
        self.updater
            .set_auto_check_pref(crate::preferences::default_auto_check());
        self.note = Some("Saved preferences cleared.".to_owned());
    }

    pub fn refresh_profiles_from_settings(&mut self) {
        self.fetch_profiles();
        self.note = Some("Refreshing gateway profiles…".to_owned());
    }

    // ── Agents / bot appearance ─────────────────────────────────────────────────────────────

    pub fn agent_profile(&self) -> Option<&ProfileRow> {
        let name = self.agent_settings_profile.as_deref()?;
        self.profiles.iter().find(|row| row.name == name)
    }

    pub fn open_agents_panel(&mut self) {
        if self.agent_busy || self.agent_manage_busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        self.profile_picker_open = false;
        self.session_menu_open = false;
        self.settings_open = false;
        self.model_picker_open = false;
        self.model_options_open = false;
        self.rename_open = false;
        self.confirm_delete = None;
        let target = if self.profiles.iter().any(|row| row.name == self.profile) {
            self.profile.clone()
        } else if let Some(first) = self.profiles.first() {
            first.name.clone()
        } else {
            self.profile.clone()
        };
        self.agent_settings_profile = Some(target.clone());
        self.agent_search = TextEdit::new("");
        self.agent_title_draft = TextEdit::new(
            self.profiles
                .iter()
                .find(|row| row.name == target)
                .map(profile_label_for)
                .unwrap_or_else(|| profile_label_for_name(&target)),
        );
        self.agent_section = AgentSection::General;
        self.agent_dialog = AgentDialog::None;
        self.agent_dialog_target = None;
        self.agent_describe = None;
        self.agent_describe_for = None;
        self.agent_describe_loading = false;
        self.agent_soul_draft = TextEdit::new("");
        self.agent_soul_baseline.clear();
        self.agent_soul_busy = false;
        self.agent_soul_seq = self.agent_soul_seq.wrapping_add(1);
        self.agent_description_draft = TextEdit::new("");
        self.agent_description_baseline.clear();
        self.agent_description_busy = false;
        self.agent_description_seq = self.agent_description_seq.wrapping_add(1);
        self.clear_agent_capability_drafts();
        self.agent_capabilities_busy = false;
        self.agent_capabilities_seq = self.agent_capabilities_seq.wrapping_add(1);
        self.reset_agent_config();
        self.agent_model_providers.clear();
        self.agent_model_loading = false;
        self.pending_agent_model_confirmation = None;
        self.agent_error = None;
        self.agents_open = true;
        self.sync_avatar_photos();
        self.load_agent_describe();
    }

    pub fn close_agents_panel(&mut self) {
        if self.agent_busy
            || self.agent_manage_busy
            || self.agent_soul_busy
            || self.agent_model_busy
            || self.agent_description_busy
            || self.agent_capabilities_busy
            || self.agent_config_busy
        {
            return;
        }
        self.agents_open = false;
        self.agent_search = TextEdit::new("");
        self.agent_dialog = AgentDialog::None;
        self.agent_dialog_target = None;
        self.pending_agent_model_confirmation = None;
        self.agent_error = None;
    }

    pub fn select_agent_for_settings(&mut self, name: &str) {
        if self.agent_busy
            || self.agent_manage_busy
            || self.agent_soul_busy
            || self.agent_model_busy
            || self.agent_description_busy
            || self.agent_capabilities_busy
            || self.agent_config_busy
        {
            return;
        }
        let Some(row) = self.profiles.iter().find(|row| row.name == name) else {
            return;
        };
        self.agent_settings_profile = Some(name.to_owned());
        self.agent_title_draft = TextEdit::new(profile_label_for(row));
        self.agent_section = AgentSection::General;
        self.agent_dialog = AgentDialog::None;
        self.agent_dialog_target = None;
        self.agent_describe = None;
        self.agent_describe_for = None;
        self.agent_describe_loading = false;
        self.agent_describe_seq = self.agent_describe_seq.wrapping_add(1);
        self.agent_soul_draft = TextEdit::new("");
        self.agent_soul_baseline.clear();
        self.agent_soul_seq = self.agent_soul_seq.wrapping_add(1);
        self.agent_model_providers.clear();
        self.agent_model_loading = false;
        self.agent_model_seq = self.agent_model_seq.wrapping_add(1);
        self.pending_agent_model_confirmation = None;
        self.agent_error = None;
        self.sync_avatar_photos();
        self.load_agent_describe();
    }

    pub fn set_agent_section(&mut self, section: AgentSection) {
        self.agent_section = section;
        self.agent_error = None;
        self.agent_config_select_open = None;
        self.agent_config_select_search = TextEdit::new("");
        if matches!(
            section,
            AgentSection::Instructions
                | AgentSection::Model
                | AgentSection::Skills
                | AgentSection::Toolsets
                | AgentSection::McpServers
        ) {
            self.load_agent_describe();
        }
        if crate::agent_config::is_config_section(section) {
            self.load_agent_config();
        }
        if section == AgentSection::Model {
            self.load_agent_models();
        }
    }

    fn clear_agent_capability_drafts(&mut self) {
        self.agent_disabled_skills_draft.clear();
        self.agent_disabled_skills_baseline.clear();
        self.agent_toolsets_pinned_draft = false;
        self.agent_toolsets_pinned_baseline = false;
        self.agent_toolsets_enabled_draft.clear();
        self.agent_toolsets_enabled_baseline.clear();
        self.agent_mcp_enabled_draft.clear();
        self.agent_mcp_enabled_baseline.clear();
    }

    fn adopt_agent_describe(&mut self, desc: ProfilesDescribeResult, name: String) {
        let soul_untouched = self.agent_soul_draft.text == self.agent_soul_baseline;
        if soul_untouched {
            self.agent_soul_baseline = desc.soul.clone();
            self.agent_soul_draft = TextEdit::new(desc.soul.clone());
        }
        let description_untouched =
            self.agent_description_draft.text == self.agent_description_baseline;
        if description_untouched {
            self.agent_description_baseline = desc.description.clone();
            self.agent_description_draft = TextEdit::new(desc.description.clone());
        }
        self.agent_disabled_skills_baseline = desc
            .skills
            .iter()
            .filter(|skill| !skill.enabled)
            .map(|skill| skill.name.clone())
            .collect();
        self.agent_disabled_skills_draft = self.agent_disabled_skills_baseline.clone();
        self.agent_toolsets_pinned_baseline = desc.toolsets_pinned;
        self.agent_toolsets_pinned_draft = desc.toolsets_pinned;
        self.agent_toolsets_enabled_baseline = desc
            .toolsets
            .iter()
            .filter(|toolset| toolset.enabled)
            .map(|toolset| toolset.name.clone())
            .collect();
        self.agent_toolsets_enabled_draft = self.agent_toolsets_enabled_baseline.clone();
        self.agent_mcp_enabled_baseline = desc
            .mcp_servers
            .iter()
            .filter(|server| server.enabled)
            .map(|server| server.name.clone())
            .collect();
        self.agent_mcp_enabled_draft = self.agent_mcp_enabled_baseline.clone();
        self.agent_describe_for = Some(name);
        self.agent_describe = Some(desc);
    }

    pub fn load_agent_describe(&mut self) {
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        if self.demo {
            let Some(row) = self.profiles.iter().find(|row| row.name == name).cloned() else {
                return;
            };
            let soul = self
                .demo_agent_souls
                .get(&name)
                .cloned()
                .unwrap_or_else(|| demo_soul_for(&row));
            let (skills, toolsets, mcp_servers) = demo_agent_capabilities();
            let desc = ProfilesDescribeResult {
                name: name.clone(),
                description: row.description.clone(),
                soul,
                model: ProfileModelPin {
                    provider: row.provider.clone().unwrap_or_default(),
                    default: row.model.clone().unwrap_or_default(),
                },
                skills,
                toolsets,
                toolsets_pinned: false,
                mcp_servers,
            };
            self.agent_describe_loading = false;
            self.adopt_agent_describe(desc, name);
            return;
        }
        if self.agent_describe_loading {
            return;
        }
        if self.agent_describe_for.as_deref() == Some(name.as_str())
            && self.agent_describe.is_some()
        {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        self.agent_describe_loading = true;
        self.agent_describe_seq = self.agent_describe_seq.wrapping_add(1);
        let seq = self.agent_describe_seq;
        let generation = self.connect_gen;
        let requested = name.clone();
        let _ = rune::task::spawn("hermes agent describe", move || {
            let result = client
                .request_for_profile(
                    &requested,
                    "profiles.describe",
                    profile_describe_params(&requested),
                )
                .and_then(|value| {
                    parse_value::<ProfilesDescribeResult>(value, "profiles.describe")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.agent_describe_seq != seq
                    || s.agent_settings_profile.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                s.agent_describe_loading = false;
                match result {
                    Ok(desc) => {
                        s.adopt_agent_describe(desc, requested);
                        s.agent_error = None;
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not load agent settings: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn save_agent_soul(&mut self) {
        if self.agent_soul_busy {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let content = self.agent_soul_draft.text.clone();
        if self.agent_describe_for.as_deref() == Some(name.as_str())
            && content == self.agent_soul_baseline
        {
            return;
        }
        self.agent_error = None;
        if self.demo {
            self.demo_agent_souls.insert(name, content.clone());
            self.agent_soul_baseline = content;
            if let Some(desc) = self.agent_describe.as_mut() {
                desc.soul = self.agent_soul_baseline.clone();
            }
            self.note = Some("Agent instructions saved.".to_owned());
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        self.agent_soul_busy = true;
        self.agent_soul_seq = self.agent_soul_seq.wrapping_add(1);
        let seq = self.agent_soul_seq;
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes agent soul save", move || {
            let result = client
                .request_for_profile(
                    &name,
                    "profiles.configure",
                    profile_soul_params(&name, &content),
                )
                .and_then(|value| {
                    parse_value::<ProfilesConfigureResult>(value, "profiles.configure")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_soul_seq != seq {
                    return;
                }
                s.agent_soul_busy = false;
                match result {
                    Ok(result) if result.applied.soul == Some(true) => {
                        if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                            s.agent_soul_baseline = content.clone();
                            if s.agent_soul_draft.text == content
                                && let Some(desc) = s.agent_describe.as_mut()
                            {
                                desc.soul = content.clone();
                            }
                        }
                        s.agent_error = None;
                        s.note = Some("Agent instructions saved.".to_owned());
                    }
                    Ok(_) => {
                        s.agent_error =
                            Some("The gateway did not save the agent instructions.".to_owned());
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not save agent instructions: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn cancel_agent_soul(&mut self) {
        if self.agent_soul_busy {
            return;
        }
        self.agent_soul_draft = TextEdit::new(self.agent_soul_baseline.clone());
        self.agent_error = None;
    }

    pub fn agent_soul_dirty(&self) -> bool {
        self.agent_soul_draft.text != self.agent_soul_baseline
    }

    pub fn agent_description_dirty(&self) -> bool {
        self.agent_description_draft.text != self.agent_description_baseline
    }

    pub fn cancel_agent_description(&mut self) {
        if self.agent_description_busy {
            return;
        }
        self.agent_description_draft = TextEdit::new(self.agent_description_baseline.clone());
        self.agent_error = None;
    }

    pub fn save_agent_description(&mut self) {
        if self.agent_description_busy {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let content = self.agent_description_draft.text.trim().to_owned();
        if self.agent_describe_for.as_deref() == Some(name.as_str())
            && content == self.agent_description_baseline
        {
            return;
        }
        self.agent_error = None;
        if self.demo {
            if let Some(row) = self.profiles.iter_mut().find(|row| row.name == name) {
                row.description = content.clone();
            }
            if let Some(desc) = self.agent_describe.as_mut() {
                desc.description = content.clone();
            }
            self.agent_description_baseline = content.clone();
            self.agent_description_draft = TextEdit::new(content);
            self.note = Some("Agent description saved.".to_owned());
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        self.agent_description_busy = true;
        self.agent_description_seq = self.agent_description_seq.wrapping_add(1);
        let seq = self.agent_description_seq;
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes agent description save", move || {
            let result = client
                .request_for_profile(
                    &name,
                    "profiles.configure",
                    profile_description_params(&name, &content),
                )
                .and_then(|value| {
                    parse_value::<ProfilesConfigureResult>(value, "profiles.configure")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_description_seq != seq {
                    return;
                }
                s.agent_description_busy = false;
                match result {
                    Ok(result) if result.applied.description == Some(true) => {
                        if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                            if let Some(row) = s.profiles.iter_mut().find(|row| row.name == name) {
                                row.description = content.clone();
                            }
                            if let Some(desc) = s.agent_describe.as_mut() {
                                desc.description = content.clone();
                            }
                            s.agent_description_baseline = content.clone();
                            if s.agent_description_draft.text.trim() == content {
                                s.agent_description_draft = TextEdit::new(content.clone());
                            }
                        }
                        s.agent_error = None;
                        s.note = Some("Agent description saved.".to_owned());
                    }
                    Ok(_) => {
                        s.agent_error =
                            Some("The gateway did not save the agent description.".to_owned());
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not save agent description: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn agent_skills_dirty(&self) -> bool {
        !names_same_set(
            &self.agent_disabled_skills_draft,
            &self.agent_disabled_skills_baseline,
        )
    }

    pub fn toggle_agent_skill(&mut self, index: usize) {
        if self.agent_capabilities_busy || self.agent_describe_loading {
            return;
        }
        let Some(name) = self
            .agent_describe
            .as_ref()
            .and_then(|desc| desc.skills.get(index))
            .map(|skill| skill.name.clone())
        else {
            return;
        };
        if let Some(position) = self
            .agent_disabled_skills_draft
            .iter()
            .position(|candidate| candidate == &name)
        {
            self.agent_disabled_skills_draft.remove(position);
        } else {
            self.agent_disabled_skills_draft.push(name);
        }
        self.agent_error = None;
    }

    pub fn cancel_agent_skills(&mut self) {
        if self.agent_capabilities_busy {
            return;
        }
        self.agent_disabled_skills_draft = self.agent_disabled_skills_baseline.clone();
        self.agent_error = None;
    }

    fn ordered_disabled_skills(&self) -> Vec<String> {
        let mut ordered = Vec::new();
        if let Some(desc) = &self.agent_describe {
            for skill in &desc.skills {
                if self.agent_disabled_skills_draft.contains(&skill.name) {
                    ordered.push(skill.name.clone());
                }
            }
        }
        for name in &self.agent_disabled_skills_draft {
            if !ordered.contains(name) {
                ordered.push(name.clone());
            }
        }
        ordered
    }

    fn submit_capability_save(
        &mut self,
        job: &'static str,
        params: Value,
        apply: impl Fn(&mut State, &ProfilesConfigureResult) -> bool + Send + 'static,
    ) -> bool {
        let Some(name) = self.agent_settings_profile.clone() else {
            return false;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return false;
        };
        self.agent_capabilities_busy = true;
        self.agent_capabilities_seq = self.agent_capabilities_seq.wrapping_add(1);
        let seq = self.agent_capabilities_seq;
        let generation = self.connect_gen;
        let _ = rune::task::spawn(job, move || {
            let result = client
                .request_for_profile(&name, "profiles.configure", params)
                .and_then(|value| {
                    parse_value::<ProfilesConfigureResult>(value, "profiles.configure")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_capabilities_seq != seq {
                    return;
                }
                s.agent_capabilities_busy = false;
                match result {
                    Ok(result) => {
                        if apply(s, &result) {
                            s.agent_error = None;
                        } else {
                            s.agent_error =
                                Some("The gateway did not save the agent capabilities.".to_owned());
                        }
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not save agent capabilities: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
        true
    }

    pub fn save_agent_skills(&mut self) {
        if self.agent_capabilities_busy || !self.agent_skills_dirty() {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let disabled = self.ordered_disabled_skills();
        self.agent_error = None;
        if self.demo {
            if let Some(desc) = self.agent_describe.as_mut() {
                for skill in &mut desc.skills {
                    skill.enabled = !disabled.contains(&skill.name);
                }
            }
            self.agent_disabled_skills_baseline = disabled;
            self.agent_disabled_skills_draft = self.agent_disabled_skills_baseline.clone();
            self.note = Some("Agent skills updated.".to_owned());
            return;
        }
        let params = profile_skills_params(&name, &disabled);
        let skill_name = name.clone();
        let skill_disabled = disabled.clone();
        let _ =
            self.submit_capability_save("hermes agent skills save", params, move |s, result| {
                if result.applied.skills != Some(true) {
                    return false;
                }
                if s.agent_settings_profile.as_deref() == Some(skill_name.as_str()) {
                    if let Some(desc) = s.agent_describe.as_mut() {
                        for skill in &mut desc.skills {
                            skill.enabled = !skill_disabled.contains(&skill.name);
                        }
                    }
                    s.agent_disabled_skills_baseline = skill_disabled.clone();
                    s.agent_disabled_skills_draft = skill_disabled.clone();
                }
                s.note = Some("Agent skills updated.".to_owned());
                true
            });
    }

    pub fn agent_toolsets_dirty(&self) -> bool {
        self.agent_toolsets_pinned_draft != self.agent_toolsets_pinned_baseline
            || (self.agent_toolsets_pinned_draft
                && !names_same_set(
                    &self.agent_toolsets_enabled_draft,
                    &self.agent_toolsets_enabled_baseline,
                ))
    }

    pub fn effective_toolset_enabled(&self, index: usize) -> bool {
        let Some(toolset) = self
            .agent_describe
            .as_ref()
            .and_then(|desc| desc.toolsets.get(index))
        else {
            return false;
        };
        if self.agent_toolsets_pinned_draft {
            self.agent_toolsets_enabled_draft.contains(&toolset.name)
        } else {
            toolset.enabled
        }
    }

    pub fn toggle_agent_toolset(&mut self, index: usize) {
        if self.agent_capabilities_busy || self.agent_describe_loading {
            return;
        }
        let Some(name) = self
            .agent_describe
            .as_ref()
            .and_then(|desc| desc.toolsets.get(index).map(|toolset| toolset.name.clone()))
        else {
            return;
        };
        if !self.agent_toolsets_pinned_draft {
            self.agent_toolsets_pinned_draft = true;
            self.agent_toolsets_enabled_draft = self
                .agent_describe
                .as_ref()
                .map(|desc| {
                    desc.toolsets
                        .iter()
                        .filter(|toolset| toolset.enabled)
                        .map(|toolset| toolset.name.clone())
                        .collect()
                })
                .unwrap_or_default();
        }
        if let Some(position) = self
            .agent_toolsets_enabled_draft
            .iter()
            .position(|candidate| candidate == &name)
        {
            self.agent_toolsets_enabled_draft.remove(position);
        } else {
            self.agent_toolsets_enabled_draft.push(name);
        }
        self.agent_error = None;
    }

    pub fn reset_agent_toolsets_to_default(&mut self) {
        if self.agent_capabilities_busy || self.agent_describe_loading {
            return;
        }
        self.agent_toolsets_pinned_draft = false;
        self.agent_toolsets_enabled_draft.clear();
        self.agent_error = None;
    }

    pub fn cancel_agent_toolsets(&mut self) {
        if self.agent_capabilities_busy {
            return;
        }
        self.agent_toolsets_pinned_draft = self.agent_toolsets_pinned_baseline;
        self.agent_toolsets_enabled_draft = self.agent_toolsets_enabled_baseline.clone();
        self.agent_error = None;
    }

    fn ordered_enabled_toolsets(&self) -> Vec<String> {
        if !self.agent_toolsets_pinned_draft {
            return Vec::new();
        }
        let mut ordered = Vec::new();
        if let Some(desc) = &self.agent_describe {
            for toolset in &desc.toolsets {
                if self.agent_toolsets_enabled_draft.contains(&toolset.name) {
                    ordered.push(toolset.name.clone());
                }
            }
        }
        for name in &self.agent_toolsets_enabled_draft {
            if !ordered.contains(name) {
                ordered.push(name.clone());
            }
        }
        ordered
    }

    pub fn save_agent_toolsets(&mut self) {
        if self.agent_capabilities_busy || !self.agent_toolsets_dirty() {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let pinned = self.agent_toolsets_pinned_draft;
        let enabled = self.ordered_enabled_toolsets();
        self.agent_error = None;
        if self.demo {
            if let Some(desc) = self.agent_describe.as_mut() {
                desc.toolsets_pinned = pinned;
                for toolset in &mut desc.toolsets {
                    if pinned {
                        toolset.enabled = enabled.contains(&toolset.name);
                    } else {
                        toolset.enabled = demo_default_toolset_enabled(&toolset.name);
                    }
                }
            }
            self.agent_toolsets_pinned_baseline = pinned;
            self.agent_toolsets_enabled_baseline = if pinned {
                enabled.clone()
            } else {
                self.agent_describe
                    .as_ref()
                    .map(|desc| {
                        desc.toolsets
                            .iter()
                            .filter(|toolset| toolset.enabled)
                            .map(|toolset| toolset.name.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            self.agent_toolsets_enabled_draft = self.agent_toolsets_enabled_baseline.clone();
            self.agent_toolsets_pinned_draft = pinned;
            self.note = Some("Agent toolsets updated.".to_owned());
            return;
        }
        let params = profile_toolsets_params(&name, &enabled);
        let _ =
            self.submit_capability_save("hermes agent toolsets save", params, move |s, result| {
                if result.applied.toolsets != Some(true) {
                    return false;
                }
                if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                    if let Some(desc) = s.agent_describe.as_mut() {
                        desc.toolsets_pinned = pinned;
                        if pinned {
                            for toolset in &mut desc.toolsets {
                                toolset.enabled = enabled.contains(&toolset.name);
                            }
                        }
                    }
                    s.agent_toolsets_pinned_baseline = pinned;
                    s.agent_toolsets_pinned_draft = pinned;
                    if pinned {
                        s.agent_toolsets_enabled_baseline = enabled.clone();
                    } else {
                        s.agent_toolsets_enabled_baseline = s
                            .agent_describe
                            .as_ref()
                            .map(|desc| {
                                desc.toolsets
                                    .iter()
                                    .filter(|toolset| toolset.enabled)
                                    .map(|toolset| toolset.name.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                    }
                    s.agent_toolsets_enabled_draft = s.agent_toolsets_enabled_baseline.clone();
                    if !pinned {
                        s.agent_describe_for = None;
                        s.load_agent_describe();
                    }
                }
                s.note = Some("Agent toolsets updated.".to_owned());
                true
            });
    }

    pub fn agent_mcp_dirty(&self) -> bool {
        !names_same_set(
            &self.agent_mcp_enabled_draft,
            &self.agent_mcp_enabled_baseline,
        )
    }

    pub fn toggle_agent_mcp(&mut self, index: usize) {
        if self.agent_capabilities_busy || self.agent_describe_loading {
            return;
        }
        let Some(name) = self
            .agent_describe
            .as_ref()
            .and_then(|desc| desc.mcp_servers.get(index))
            .map(|server| server.name.clone())
        else {
            return;
        };
        if let Some(position) = self
            .agent_mcp_enabled_draft
            .iter()
            .position(|candidate| candidate == &name)
        {
            self.agent_mcp_enabled_draft.remove(position);
        } else {
            self.agent_mcp_enabled_draft.push(name);
        }
        self.agent_error = None;
    }

    pub fn cancel_agent_mcp(&mut self) {
        if self.agent_capabilities_busy {
            return;
        }
        self.agent_mcp_enabled_draft = self.agent_mcp_enabled_baseline.clone();
        self.agent_error = None;
    }

    fn ordered_enabled_mcp(&self) -> Vec<String> {
        let mut ordered = Vec::new();
        if let Some(desc) = &self.agent_describe {
            for server in &desc.mcp_servers {
                if self.agent_mcp_enabled_draft.contains(&server.name) {
                    ordered.push(server.name.clone());
                }
            }
        }
        for name in &self.agent_mcp_enabled_draft {
            if !ordered.contains(name) {
                ordered.push(name.clone());
            }
        }
        ordered
    }

    pub fn save_agent_mcp(&mut self) {
        if self.agent_capabilities_busy || !self.agent_mcp_dirty() {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let enabled = self.ordered_enabled_mcp();
        self.agent_error = None;
        if self.demo {
            if let Some(desc) = self.agent_describe.as_mut() {
                for server in &mut desc.mcp_servers {
                    server.enabled = enabled.contains(&server.name);
                }
            }
            self.agent_mcp_enabled_baseline = enabled.clone();
            self.agent_mcp_enabled_draft = enabled;
            self.note = Some("Agent MCP servers updated.".to_owned());
            return;
        }
        let params = profile_mcp_servers_params(&name, &enabled);
        let _ = self.submit_capability_save(
            "hermes agent mcp servers save",
            params,
            move |s, result| {
                if result.applied.mcp_servers != Some(true) {
                    return false;
                }
                if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                    if let Some(desc) = s.agent_describe.as_mut() {
                        for server in &mut desc.mcp_servers {
                            server.enabled = enabled.contains(&server.name);
                        }
                    }
                    s.agent_mcp_enabled_baseline = enabled.clone();
                    s.agent_mcp_enabled_draft = enabled.clone();
                }
                s.note = Some("Agent MCP servers updated.".to_owned());
                true
            },
        );
    }

    // ── Schema-driven agent config sections (Chat/Memory/Workspace/Limits/Safety) ───────────

    fn reset_agent_config(&mut self) {
        self.agent_config_loading = false;
        self.agent_config_busy = false;
        self.agent_config_seq = self.agent_config_seq.wrapping_add(1);
        self.agent_config_for = None;
        self.agent_config_schema.clear();
        self.agent_config_values.clear();
        self.agent_config_drafts.clear();
        self.agent_config_text_baseline.clear();
        self.agent_config_text.clear();
        self.agent_config_select_open = None;
        self.agent_config_select_search = TextEdit::new("");
    }

    fn apply_agent_config_loaded(
        &mut self,
        schema: ConfigSchemaResponse,
        config: &Value,
        name: String,
    ) {
        self.agent_config_schema = schema.fields_map();
        self.agent_config_values.clear();
        self.agent_config_drafts.clear();
        self.agent_config_text_baseline.clear();
        self.agent_config_text.clear();
        self.agent_config_select_open = None;
        self.agent_config_select_search = TextEdit::new("");
        for spec in crate::agent_config::all_fields() {
            let kind =
                crate::agent_config::effective_kind(spec, self.agent_config_schema.get(spec.key));
            let value = crate::agent_config::get_dotted(config, spec.key)
                .cloned()
                .unwrap_or_else(|| default_agent_config_value(kind));
            self.agent_config_values
                .insert(spec.key.to_owned(), value.clone());
            self.agent_config_drafts
                .insert(spec.key.to_owned(), value.clone());
            if matches!(
                kind,
                crate::agent_config::FieldKind::Number
                    | crate::agent_config::FieldKind::String
                    | crate::agent_config::FieldKind::Text
                    | crate::agent_config::FieldKind::List
            ) {
                let text = crate::agent_config::text_for_value(kind, Some(&value));
                self.agent_config_text_baseline
                    .insert(spec.key.to_owned(), text.clone());
                self.agent_config_text
                    .insert(spec.key.to_owned(), TextEdit::new(text));
            }
        }
        self.agent_config_for = Some(name);
        self.agent_config_loading = false;
    }

    pub fn load_agent_config(&mut self) {
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        if self.agent_config_for.as_deref() == Some(name.as_str())
            && !self.agent_config_schema.is_empty()
        {
            self.agent_config_loading = false;
            return;
        }
        if self.agent_config_loading {
            return;
        }
        if self.demo {
            let config = self
                .demo_agent_configs
                .entry(name.clone())
                .or_insert_with(crate::agent_config::demo_config)
                .clone();
            self.apply_agent_config_loaded(crate::agent_config::demo_schema(), &config, name);
            return;
        }
        let Some(handle) = self.handle.clone() else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        let Some(profile_home) = self
            .profiles
            .iter()
            .find(|row| row.name == name)
            .map(|row| row.path.clone())
        else {
            return;
        };
        let route = self.route_for_profile(&name);
        self.agent_config_loading = true;
        self.agent_config_seq = self.agent_config_seq.wrapping_add(1);
        let seq = self.agent_config_seq;
        let generation = self.connect_gen;
        let requested = name.clone();
        let _ = rune::task::spawn("hermes agent config load", move || {
            let query = encode_path_segment(&requested);
            let result = route
                .as_ref()
                .ok_or_else(|| {
                    ProtocolError::Config("No live connection for this profile.".to_owned())
                })
                .and_then(|route| {
                    route
                        .profile_rest(
                            Some(&profile_home),
                            "GET",
                            &format!("/api/config?profile={query}"),
                            None,
                        )
                        .and_then(|config| {
                            let schema = route.profile_rest(
                                Some(&profile_home),
                                "GET",
                                &format!("/api/config/schema?profile={query}"),
                                None,
                            )?;
                            let schema =
                                parse_value::<ConfigSchemaResponse>(schema, "/api/config/schema")?;
                            Ok((schema, config))
                        })
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.agent_config_seq != seq
                    || s.agent_settings_profile.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                s.agent_config_loading = false;
                match result {
                    Ok((schema, config)) => {
                        if config.is_object() {
                            s.apply_agent_config_loaded(schema, &config, requested);
                            s.agent_error = None;
                        } else {
                            s.agent_error = Some(
                                "The gateway returned an invalid agent configuration.".to_owned(),
                            );
                        }
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not load agent configuration: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn agent_config_dirty(&self) -> bool {
        for spec in crate::agent_config::all_fields() {
            if !self.agent_config_values.contains_key(spec.key) {
                continue;
            }
            let kind =
                crate::agent_config::effective_kind(spec, self.agent_config_schema.get(spec.key));
            match kind {
                crate::agent_config::FieldKind::Bool | crate::agent_config::FieldKind::Select => {
                    if self.agent_config_drafts.get(spec.key)
                        != self.agent_config_values.get(spec.key)
                    {
                        return true;
                    }
                }
                _ => {
                    if let Some(edit) = self.agent_config_text.get(spec.key) {
                        let baseline = self
                            .agent_config_text_baseline
                            .get(spec.key)
                            .map(String::as_str)
                            .unwrap_or("");
                        if edit.text != baseline {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    pub fn toggle_agent_config_bool(&mut self, key: &str) {
        if self.agent_config_busy || self.agent_config_loading {
            return;
        }
        let current = crate::agent_config::value_bool(self.agent_config_drafts.get(key));
        self.agent_config_drafts
            .insert(key.to_owned(), Value::Bool(!current));
        self.agent_error = None;
    }

    pub fn toggle_agent_config_select(&mut self, key: &str) {
        if self.agent_config_busy || self.agent_config_loading {
            return;
        }
        if self.agent_config_select_open.as_deref() == Some(key) {
            self.agent_config_select_open = None;
        } else {
            self.agent_config_select_open = Some(key.to_owned());
            self.agent_config_select_search = TextEdit::new("");
        }
        self.agent_error = None;
    }

    pub fn set_agent_config_option(&mut self, key: &str, value: &str) {
        if self.agent_config_busy || self.agent_config_loading {
            return;
        }
        self.agent_config_drafts
            .insert(key.to_owned(), Value::String(value.to_owned()));
        self.agent_config_select_open = None;
        self.agent_config_select_search = TextEdit::new("");
        self.agent_error = None;
    }

    pub fn cancel_agent_config(&mut self) {
        if self.agent_config_busy || self.agent_config_loading {
            return;
        }
        self.agent_config_drafts = self.agent_config_values.clone();
        for spec in crate::agent_config::all_fields() {
            let kind =
                crate::agent_config::effective_kind(spec, self.agent_config_schema.get(spec.key));
            if matches!(
                kind,
                crate::agent_config::FieldKind::Number
                    | crate::agent_config::FieldKind::String
                    | crate::agent_config::FieldKind::Text
                    | crate::agent_config::FieldKind::List
            ) {
                let text = self
                    .agent_config_text_baseline
                    .get(spec.key)
                    .cloned()
                    .unwrap_or_default();
                self.agent_config_text
                    .insert(spec.key.to_owned(), TextEdit::new(text));
            }
        }
        self.agent_config_select_open = None;
        self.agent_config_select_search = TextEdit::new("");
        self.agent_error = None;
    }

    fn apply_agent_config_updates(&mut self, updates: &[(String, Value)]) {
        for (key, value) in updates {
            self.agent_config_values.insert(key.clone(), value.clone());
            self.agent_config_drafts.insert(key.clone(), value.clone());
            if let Some(spec) = crate::agent_config::field_spec(key) {
                let kind =
                    crate::agent_config::effective_kind(spec, self.agent_config_schema.get(key));
                if matches!(
                    kind,
                    crate::agent_config::FieldKind::Number
                        | crate::agent_config::FieldKind::String
                        | crate::agent_config::FieldKind::Text
                        | crate::agent_config::FieldKind::List
                ) {
                    let text = crate::agent_config::text_for_value(kind, Some(value));
                    self.agent_config_text_baseline
                        .insert(key.clone(), text.clone());
                    self.agent_config_text
                        .insert(key.clone(), TextEdit::new(text));
                }
            }
        }
        self.agent_config_select_open = None;
        self.agent_config_select_search = TextEdit::new("");
    }

    pub fn save_agent_config(&mut self) {
        if self.agent_config_busy || self.agent_config_loading || !self.agent_config_dirty() {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let mut updates: Vec<(String, Value)> = Vec::new();
        for spec in crate::agent_config::all_fields() {
            if !self.agent_config_values.contains_key(spec.key) {
                continue;
            }
            let kind =
                crate::agent_config::effective_kind(spec, self.agent_config_schema.get(spec.key));
            match kind {
                crate::agent_config::FieldKind::Bool | crate::agent_config::FieldKind::Select => {
                    let draft = self
                        .agent_config_drafts
                        .get(spec.key)
                        .cloned()
                        .unwrap_or(Value::Null);
                    if Some(&draft) != self.agent_config_values.get(spec.key) {
                        updates.push((spec.key.to_owned(), draft));
                    }
                }
                _ => {
                    let Some(edit) = self.agent_config_text.get(spec.key) else {
                        continue;
                    };
                    let baseline = self
                        .agent_config_text_baseline
                        .get(spec.key)
                        .map(String::as_str)
                        .unwrap_or("");
                    if edit.text == baseline {
                        continue;
                    }
                    match crate::agent_config::parse_text(kind, &edit.text, spec.label) {
                        Ok(value) => {
                            if Some(&value) != self.agent_config_values.get(spec.key) {
                                updates.push((spec.key.to_owned(), value));
                            }
                        }
                        Err(message) => {
                            self.agent_error = Some(message);
                            return;
                        }
                    }
                }
            }
        }
        if updates.is_empty() {
            self.agent_error = None;
            return;
        }
        self.agent_error = None;
        if self.demo {
            self.apply_agent_config_updates(&updates);
            let entry = self
                .demo_agent_configs
                .entry(name.clone())
                .or_insert_with(crate::agent_config::demo_config);
            for (key, value) in &updates {
                crate::agent_config::set_dotted(entry, key, value.clone());
            }
            self.note = Some("Agent configuration saved.".to_owned());
            return;
        }
        let Some(handle) = self.handle.clone() else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        let Some(profile_home) = self
            .profiles
            .iter()
            .find(|row| row.name == name)
            .map(|row| row.path.clone())
        else {
            return;
        };
        let route = self.route_for_profile(&name);
        let partial = crate::agent_config::nested_partial(&updates);
        let body = json!({"config": partial});
        let path = format!("/api/config?profile={}", encode_path_segment(&name));
        self.agent_config_busy = true;
        self.agent_config_seq = self.agent_config_seq.wrapping_add(1);
        let seq = self.agent_config_seq;
        let generation = self.connect_gen;
        let request_name = name.clone();
        let _ = rune::task::spawn("hermes agent config save", move || {
            let result = route
                .as_ref()
                .ok_or_else(|| {
                    ProtocolError::Config("No live connection for this profile.".to_owned())
                })
                .and_then(|route| {
                    route.profile_rest(Some(&profile_home), "PUT", &path, Some(&body))
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_config_seq != seq {
                    return;
                }
                s.agent_config_busy = false;
                match result {
                    Ok(_) => {
                        if s.agent_settings_profile.as_deref() == Some(request_name.as_str()) {
                            s.apply_agent_config_updates(&updates);
                        }
                        s.agent_error = None;
                        s.note = Some("Agent configuration saved.".to_owned());
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not save agent configuration: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn load_agent_models(&mut self) {
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        if self.demo {
            if self.agent_model_providers.is_empty() {
                self.agent_model_providers = demo_model_providers();
            }
            self.agent_model_loading = false;
            return;
        }
        if self.agent_model_loading || !self.agent_model_providers.is_empty() {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        self.agent_model_loading = true;
        self.agent_model_seq = self.agent_model_seq.wrapping_add(1);
        let seq = self.agent_model_seq;
        let generation = self.connect_gen;
        let requested = name.clone();
        let _ = rune::task::spawn("hermes agent model catalog", move || {
            let result = client
                .request_for_profile(
                    &requested,
                    "model.options",
                    model_options_params(None, false),
                )
                .and_then(|value| parse_value::<ModelOptionsResult>(value, "model.options"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.agent_model_seq != seq
                    || s.agent_settings_profile.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                s.agent_model_loading = false;
                match result {
                    Ok(options) => {
                        s.agent_model_providers = options.providers;
                        s.agent_error = None;
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not load agent models: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn choose_agent_model(&mut self, provider: &str, model: &str) {
        if self.agent_model_busy || provider.trim().is_empty() || model.trim().is_empty() {
            return;
        }
        self.pending_agent_model_confirmation = None;
        let label = self
            .agent_model_providers
            .iter()
            .find(|candidate| candidate.slug == provider)
            .map(|candidate| {
                if candidate.name.trim().is_empty() {
                    candidate.slug.clone()
                } else {
                    candidate.name.clone()
                }
            })
            .unwrap_or_else(|| provider.to_owned());
        self.save_agent_model_pin(provider.to_owned(), label, model.to_owned(), false);
    }

    pub fn confirm_agent_model_pin(&mut self) {
        let Some(pending) = self.pending_agent_model_confirmation.clone() else {
            return;
        };
        if pending.profile != self.agent_settings_profile.clone().unwrap_or_default() {
            self.pending_agent_model_confirmation = None;
            return;
        }
        self.save_agent_model_pin(
            pending.provider,
            pending.provider_label,
            pending.model,
            true,
        );
    }

    pub fn cancel_agent_model_pin(&mut self) {
        if self.agent_model_busy {
            return;
        }
        self.pending_agent_model_confirmation = None;
        self.agent_error = None;
    }

    fn save_agent_model_pin(
        &mut self,
        provider: String,
        provider_label: String,
        model: String,
        confirmed: bool,
    ) {
        if self.agent_model_busy {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        self.agent_error = None;
        if self.demo {
            if let Some(row) = self.profiles.iter_mut().find(|row| row.name == name) {
                row.provider = Some(provider.clone());
                row.model = Some(model.clone());
            }
            if let Some(desc) = self.agent_describe.as_mut() {
                desc.model.provider = provider;
                desc.model.default = model.clone();
            }
            self.pending_agent_model_confirmation = None;
            self.note = Some(format!(
                "{} now uses {} as its default model.",
                self.profile_label_for_name(&name),
                self.agent_model_pin_label(&provider_label, &model)
            ));
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        self.agent_model_busy = true;
        self.agent_model_seq = self.agent_model_seq.wrapping_add(1);
        let seq = self.agent_model_seq;
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes agent model pin", move || {
            let result = client
                .request_for_profile(
                    &name,
                    "profiles.configure",
                    profile_model_params(&name, &provider, &model, confirmed),
                )
                .and_then(|value| {
                    parse_value::<ProfilesConfigureResult>(value, "profiles.configure")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_model_seq != seq {
                    return;
                }
                s.agent_model_busy = false;
                match result {
                    Ok(result) if result.confirm_required == Some(true) && !confirmed => {
                        if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                            s.pending_agent_model_confirmation = Some(AgentModelConfirmation {
                                profile: name.clone(),
                                provider: provider.clone(),
                                provider_label: provider_label.clone(),
                                model: model.clone(),
                                message: result.confirm_message.unwrap_or_else(|| {
                                    "The gateway requires confirmation for this model.".to_owned()
                                }),
                            });
                            s.agent_error = None;
                        }
                    }
                    Ok(result) if result.applied.model == Some(true) => {
                        if let Some(row) = s.profiles.iter_mut().find(|row| row.name == name) {
                            row.provider = Some(provider.clone());
                            row.model = Some(model.clone());
                        }
                        if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                            if let Some(desc) = s.agent_describe.as_mut() {
                                desc.model.provider = provider.clone();
                                desc.model.default = model.clone();
                            }
                            s.pending_agent_model_confirmation = None;
                            s.agent_error = None;
                            s.note = Some(format!(
                                "{} now uses {} as its default model.",
                                profile_label_for_name(&name),
                                if provider_label.trim().is_empty() {
                                    format!("{provider}/{model}")
                                } else {
                                    format!("{provider_label} · {model}")
                                }
                            ));
                        }
                    }
                    Ok(_) => {
                        if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                            s.pending_agent_model_confirmation = None;
                            s.agent_error =
                                Some("The gateway did not save the agent model pin.".to_owned());
                        }
                    }
                    Err(error) => {
                        if s.agent_settings_profile.as_deref() == Some(name.as_str()) {
                            s.pending_agent_model_confirmation = None;
                            s.agent_error = Some(format!(
                                "Could not save agent model: {}",
                                friendly_error(&error)
                            ));
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    fn agent_model_pin_label(&self, provider_label: &str, model: &str) -> String {
        if provider_label.trim().is_empty() {
            model.to_owned()
        } else {
            format!("{provider_label} · {model}")
        }
    }

    fn profile_label_for_name(&self, name: &str) -> String {
        self.profiles
            .iter()
            .find(|row| row.name == name)
            .map(profile_label_for)
            .unwrap_or_else(|| profile_label_for_name(name))
    }

    pub fn default_agent_name(&self) -> String {
        self.default_profile
            .clone()
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                self.profiles
                    .iter()
                    .find(|row| row.is_default)
                    .map(|row| row.name.clone())
            })
            .unwrap_or_else(|| "default".to_owned())
    }

    pub fn is_default_agent(&self, name: &str) -> bool {
        self.default_agent_name().eq_ignore_ascii_case(name.trim())
    }

    pub fn make_default_agent(&mut self) {
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        if self.is_default_agent(&name) {
            return;
        }
        self.default_profile = Some(name.clone());
        self.persist_preferences();
        self.agent_error = None;
        self.note = Some(format!(
            "{} is now the default agent.",
            self.profile_label_for_name(&name)
        ));
    }

    pub fn open_create_agent_dialog(&mut self, duplicate_from: Option<&str>) {
        if self.agent_manage_busy || self.agent_busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        let source = duplicate_from.map(str::to_owned);
        let clone_from = source.clone().or_else(|| {
            self.profiles
                .iter()
                .find(|row| row.is_default)
                .or_else(|| self.profiles.first())
                .map(|row| row.name.clone())
        });
        self.agent_dialog = AgentDialog::Create;
        self.agent_dialog_target = source;
        self.agent_dialog_clone_from = clone_from;
        self.agent_dialog_name = TextEdit::new("");
        self.agent_dialog_soul = TextEdit::new("");
        self.agent_error = None;
    }

    pub fn select_agent_clone_source(&mut self, source: Option<&str>) {
        if self.agent_manage_busy {
            return;
        }
        self.agent_dialog_clone_from = source
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .map(str::to_owned);
        self.agent_error = None;
    }

    pub fn open_rename_agent_dialog(&mut self) {
        if self.agent_manage_busy || self.agent_busy {
            return;
        }
        let Some(row) = self.agent_profile().cloned() else {
            return;
        };
        let initial = if row.is_default {
            let display = row.display_name.trim();
            if display.is_empty() {
                row.name.clone()
            } else {
                display.to_owned()
            }
        } else {
            row.name.clone()
        };
        self.agent_dialog = AgentDialog::Rename;
        self.agent_dialog_target = Some(row.name);
        self.agent_dialog_name = TextEdit::new(initial);
        self.agent_error = None;
    }

    pub fn open_delete_agent_dialog(&mut self) {
        if self.agent_manage_busy || self.agent_busy {
            return;
        }
        let Some(row) = self.agent_profile().cloned() else {
            return;
        };
        if row.is_default || row.name == "default" || self.is_default_agent(&row.name) {
            self.agent_error = Some("The default agent cannot be deleted.".to_owned());
            return;
        }
        self.agent_dialog = AgentDialog::Delete;
        self.agent_dialog_target = Some(row.name);
        self.agent_error = None;
    }

    pub fn cancel_agent_dialog(&mut self) {
        if self.agent_manage_busy {
            return;
        }
        self.agent_dialog = AgentDialog::None;
        self.agent_dialog_target = None;
        self.agent_error = None;
    }

    pub fn submit_agent_dialog(&mut self) {
        match self.agent_dialog {
            AgentDialog::Create => self.submit_agent_create(),
            AgentDialog::Rename => self.submit_agent_rename(),
            AgentDialog::Delete => self.submit_agent_delete(),
            AgentDialog::None => {}
        }
    }

    fn submit_agent_create(&mut self) {
        if self.agent_manage_busy {
            return;
        }
        let name = self.agent_dialog_name.text.trim().to_owned();
        if !is_valid_profile_name(&name) {
            self.agent_error = Some(
                "Use 1-64 lowercase letters, digits, `_` or `-`, starting with a letter or digit."
                    .to_owned(),
            );
            return;
        }
        if name == "default" || self.profiles.iter().any(|row| row.name == name) {
            self.agent_error = Some(format!("An agent named `{name}` already exists."));
            return;
        }
        let clone_from = self.agent_dialog_clone_from.clone();
        let soul = self.agent_dialog_soul.text.trim().to_owned();
        let soul_opt = (!soul.is_empty()).then_some(soul.clone());
        self.agent_error = None;
        if self.demo {
            let source = clone_from
                .as_deref()
                .and_then(|source| self.profiles.iter().find(|row| row.name == source))
                .cloned();
            let model = source
                .as_ref()
                .and_then(|row| row.model.clone())
                .or_else(|| {
                    self.default_model
                        .as_ref()
                        .map(|choice| choice.model.clone())
                });
            let provider = source.as_ref().and_then(|row| row.provider.clone());
            let mut created = ProfileRow {
                name: name.clone(),
                path: format!("/home/agent/.hermes/profiles/{name}"),
                is_default: false,
                model,
                provider,
                description: String::new(),
                display_name: String::new(),
                ..ProfileRow::default()
            };
            crate::agent_avatar::set_demo_look(
                &mut created,
                None,
                Some(&crate::agent_avatar::format_orb_shape(
                    crate::agent_avatar::default_avatar_index(&name),
                    false,
                )),
                None,
            );
            self.profiles.push(created);
            if let Some(soul) = soul_opt {
                self.demo_agent_souls.insert(name.clone(), soul);
            }
            self.agent_dialog = AgentDialog::None;
            self.agent_dialog_target = None;
            self.note = Some(format!("Agent {name} created."));
            self.select_agent_for_settings(&name);
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        let scope_profile = self
            .agent_settings_profile
            .clone()
            .unwrap_or_else(|| self.profile.clone());
        let params = profile_create_params(&name, clone_from.as_deref(), soul_opt.as_deref());
        self.agent_manage_busy = true;
        self.agent_manage_seq = self.agent_manage_seq.wrapping_add(1);
        let seq = self.agent_manage_seq;
        let generation = self.connect_gen;
        let requested_name = name.clone();
        let clone_for_row = clone_from.clone();
        let soul_fallback = soul_opt.clone();
        let _ = rune::task::spawn("hermes agent create", move || {
            let result = client
                .request_for_profile(&scope_profile, "profiles.create", params)
                .and_then(|value| parse_value::<ProfilesCreateResult>(value, "profiles.create"))
                .and_then(|created| {
                    let created_name = if created.name.trim().is_empty() {
                        requested_name.clone()
                    } else {
                        created.name.clone()
                    };
                    if let Some(soul) = soul_fallback.as_deref()
                        && !created.soul_written
                    {
                        let _ = client
                            .request_for_profile(
                                &created_name,
                                "profiles.configure",
                                profile_soul_params(&created_name, soul),
                            )
                            .and_then(|value| {
                                parse_value::<ProfilesConfigureResult>(value, "profiles.configure")
                            })?;
                    }
                    Ok(created)
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_manage_seq != seq {
                    return;
                }
                s.agent_manage_busy = false;
                match result {
                    Ok(created) => {
                        let new_name = if created.name.trim().is_empty() {
                            requested_name.clone()
                        } else {
                            created.name.clone()
                        };
                        let source = clone_for_row
                            .as_deref()
                            .and_then(|source| s.profiles.iter().find(|row| row.name == source))
                            .cloned();
                        let mut row = ProfileRow {
                            name: new_name.clone(),
                            path: created.path.clone(),
                            is_default: false,
                            model: source.as_ref().and_then(|row| row.model.clone()),
                            provider: source.as_ref().and_then(|row| row.provider.clone()),
                            description: String::new(),
                            display_name: String::new(),
                            ..ProfileRow::default()
                        };
                        crate::agent_avatar::set_demo_look(
                            &mut row,
                            None,
                            Some(&crate::agent_avatar::format_orb_shape(
                                crate::agent_avatar::default_avatar_index(&new_name),
                                false,
                            )),
                            None,
                        );
                        if let Some(slot) = s.profiles.iter_mut().find(|r| r.name == new_name) {
                            *slot = row;
                        } else {
                            s.profiles.push(row);
                        }
                        s.agent_dialog = AgentDialog::None;
                        s.agent_dialog_target = None;
                        s.agent_error = None;
                        s.note = Some(format!("Agent {new_name} created."));
                        s.select_agent_for_settings(&new_name);
                        s.sync_avatar_photos();
                        s.fetch_profiles();
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not create agent: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    fn submit_agent_rename(&mut self) {
        if self.agent_manage_busy {
            return;
        }
        let Some(old) = self.agent_dialog_target.clone() else {
            return;
        };
        let Some(row) = self.profiles.iter().find(|row| row.name == old).cloned() else {
            self.agent_dialog = AgentDialog::None;
            return;
        };
        let new_name = self.agent_dialog_name.text.trim().to_owned();
        if new_name.is_empty() {
            self.agent_error = Some("Enter a name.".to_owned());
            return;
        }
        if row.is_default {
            let current = row.display_name.trim();
            if new_name == current || (current.is_empty() && new_name == row.name) {
                self.cancel_agent_dialog();
                return;
            }
        } else {
            if !is_valid_profile_name(&new_name) {
                self.agent_error = Some(
                    "Use 1-64 lowercase letters, digits, `_` or `-`, starting with a letter or digit."
                        .to_owned(),
                );
                return;
            }
            if new_name == old {
                self.cancel_agent_dialog();
                return;
            }
            if self
                .profiles
                .iter()
                .any(|candidate| candidate.name == new_name)
            {
                self.agent_error = Some(format!("An agent named `{new_name}` already exists."));
                return;
            }
        }
        self.agent_error = None;
        if self.demo {
            if row.is_default {
                if let Some(slot) = self.profiles.iter_mut().find(|slot| slot.name == old) {
                    slot.display_name = new_name.clone();
                    if slot
                        .ui_meta
                        .get("hermes-bots")
                        .and_then(Value::as_object)
                        .is_some()
                    {
                        let mut meta = slot.bot_meta();
                        meta.remove("title");
                        slot.ui_meta
                            .insert("hermes-bots".to_owned(), Value::Object(meta));
                    }
                }
                if self.agent_settings_profile.as_deref() == Some(old.as_str()) {
                    self.agent_title_draft = TextEdit::new(new_name.clone());
                }
            } else {
                if let Some(slot) = self.profiles.iter_mut().find(|slot| slot.name == old) {
                    slot.name = new_name.clone();
                    if let Some(rest) = slot.path.rsplit_once(&format!("/{old}")) {
                        slot.path = format!("{}/{new_name}", rest.0);
                    }
                }
                if self.agent_settings_profile.as_deref() == Some(old.as_str()) {
                    self.agent_settings_profile = Some(new_name.clone());
                    self.agent_title_draft = TextEdit::new(new_name.clone());
                }
                if self.profile == old {
                    self.profile = new_name.clone();
                }
                if self.default_profile.as_deref() == Some(old.as_str()) {
                    self.default_profile = Some(new_name.clone());
                    self.persist_preferences();
                }
            }
            self.agent_dialog = AgentDialog::None;
            self.agent_dialog_target = None;
            self.note = Some("Agent renamed.".to_owned());
            return;
        }
        let Some(handle) = self.handle.clone() else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        let route = self.route_for_profile(&old);
        let profile_home = row.path.clone();
        let path = format!("/api/profiles/{}", encode_path_segment(&old));
        let body = json!({"new_name": new_name});
        let was_default = row.is_default;
        let requested_new = new_name.clone();
        self.agent_manage_busy = true;
        self.agent_manage_seq = self.agent_manage_seq.wrapping_add(1);
        let seq = self.agent_manage_seq;
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes agent rename", move || {
            let result = route
                .as_ref()
                .ok_or_else(|| {
                    ProtocolError::Config("No live connection for this profile.".to_owned())
                })
                .and_then(|route| {
                    route.profile_rest(Some(&profile_home), "PATCH", &path, Some(&body))
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_manage_seq != seq {
                    return;
                }
                s.agent_manage_busy = false;
                match result {
                    Ok(value) => {
                        if was_default {
                            if let Some(slot) = s.profiles.iter_mut().find(|slot| slot.name == old)
                            {
                                slot.display_name = value
                                    .get("display_name")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|name| !name.is_empty())
                                    .unwrap_or(&requested_new)
                                    .to_owned();
                                let mut meta = slot.bot_meta();
                                meta.remove("title");
                                slot.ui_meta
                                    .insert("hermes-bots".to_owned(), Value::Object(meta));
                            }
                        } else {
                            let canonical = value
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                                .map(str::to_owned)
                                .unwrap_or_else(|| requested_new.clone());
                            let new_path =
                                value.get("path").and_then(Value::as_str).map(str::to_owned);
                            if let Some(slot) = s.profiles.iter_mut().find(|slot| slot.name == old)
                            {
                                slot.name = canonical.clone();
                                if let Some(path) = new_path {
                                    slot.path = path;
                                }
                            }
                            if s.default_profile.as_deref() == Some(old.as_str()) {
                                s.default_profile = Some(canonical.clone());
                                s.persist_preferences();
                            }
                            if s.profile == old {
                                s.switch_profile_state(&canonical);
                                if let Some(client) = &s.client {
                                    client.set_profile(Some(&s.profile));
                                }
                                s.fetch_model_defaults(false);
                                s.refresh_sessions();
                            }
                            if s.agent_settings_profile.as_deref() == Some(old.as_str()) {
                                s.agent_settings_profile = Some(canonical.clone());
                                s.agent_title_draft =
                                    TextEdit::new(s.profile_label_for_name(&canonical));
                            }
                        }
                        if s.agent_settings_profile.as_deref() == Some(old.as_str()) && was_default
                        {
                            s.agent_title_draft =
                                TextEdit::new(s.profile_label_for_name(&old).to_owned());
                        }
                        s.agent_dialog = AgentDialog::None;
                        s.agent_dialog_target = None;
                        s.agent_error = None;
                        s.note = Some("Agent renamed.".to_owned());
                        s.fetch_profiles();
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not rename agent: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    fn submit_agent_delete(&mut self) {
        if self.agent_manage_busy {
            return;
        }
        let Some(name) = self.agent_dialog_target.clone() else {
            return;
        };
        let Some(row) = self.profiles.iter().find(|row| row.name == name).cloned() else {
            self.agent_dialog = AgentDialog::None;
            return;
        };
        if row.is_default || name == "default" || self.is_default_agent(&name) {
            self.agent_error = Some("The default agent cannot be deleted.".to_owned());
            return;
        }
        self.agent_error = None;
        if self.demo {
            self.profiles.retain(|slot| slot.name != name);
            self.avatar_photos.remove(&name);
            if self.default_profile.as_deref() == Some(name.as_str()) {
                self.default_profile = None;
            }
            let fallback = self
                .profiles
                .iter()
                .find(|slot| slot.is_default)
                .or_else(|| self.profiles.first())
                .map(|slot| slot.name.clone())
                .unwrap_or_else(|| "default".to_owned());
            self.agent_settings_profile = Some(fallback.clone());
            self.agent_dialog = AgentDialog::None;
            self.agent_dialog_target = None;
            self.select_agent_for_settings(&fallback);
            if self.profile == name {
                self.switch_profile_state(&fallback);
            }
            self.note = Some("Agent deleted.".to_owned());
            return;
        }
        let Some(handle) = self.handle.clone() else {
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        let route = self.route_for_profile(&name);
        let profile_home = row.path.clone();
        let path = format!("/api/profiles/{}", encode_path_segment(&name));
        self.agent_manage_busy = true;
        self.agent_manage_seq = self.agent_manage_seq.wrapping_add(1);
        let seq = self.agent_manage_seq;
        let generation = self.connect_gen;
        let deleted_name = name.clone();
        let _ = rune::task::spawn("hermes agent delete", move || {
            let result = route
                .as_ref()
                .ok_or_else(|| {
                    ProtocolError::Config("No live connection for this profile.".to_owned())
                })
                .and_then(|route| route.profile_rest(Some(&profile_home), "DELETE", &path, None));
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_manage_seq != seq {
                    return;
                }
                s.agent_manage_busy = false;
                match result {
                    Ok(_) => {
                        s.profiles.retain(|slot| slot.name != deleted_name);
                        s.avatar_photos.remove(&deleted_name);
                        if s.default_profile.as_deref() == Some(deleted_name.as_str()) {
                            s.default_profile = None;
                            s.persist_preferences();
                        }
                        let was_active = s.profile == deleted_name;
                        let fallback = s
                            .profiles
                            .iter()
                            .find(|slot| slot.is_default)
                            .or_else(|| s.profiles.first())
                            .map(|slot| slot.name.clone())
                            .unwrap_or_else(|| "default".to_owned());
                        if s.agent_settings_profile.as_deref() == Some(deleted_name.as_str()) {
                            s.agent_settings_profile = Some(fallback.clone());
                        }
                        if was_active {
                            s.switch_profile_state(&fallback);
                            if let Some(client) = &s.client {
                                client.set_profile(Some(&s.profile));
                            }
                            s.fetch_model_defaults(false);
                            s.refresh_sessions();
                        }
                        s.agent_dialog = AgentDialog::None;
                        s.agent_dialog_target = None;
                        s.agent_error = None;
                        s.note = Some(format!("Agent {deleted_name} deleted."));
                        s.select_agent_for_settings(&fallback);
                        s.fetch_profiles();
                    }
                    Err(error) => {
                        s.agent_error = Some(format!(
                            "Could not delete agent: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn save_agent_title(&mut self) {
        let title = self.agent_title_draft.text.trim().to_owned();
        self.apply_agent_look(AgentLookPatch::Title(title));
    }

    pub fn set_agent_color(&mut self, color: &str) {
        let color = color.trim();
        if color.is_empty() {
            return;
        }
        self.apply_agent_look(AgentLookPatch::Color(color.to_owned()));
    }

    pub fn set_agent_orb(&mut self, index: u8, inverted: bool) {
        let index = crate::agent_avatar::clamp_avatar_index(i64::from(index));
        self.apply_agent_look(AgentLookPatch::Shape { index, inverted });
    }

    pub fn toggle_agent_invert(&mut self) {
        let Some(row) = self.agent_profile() else {
            return;
        };
        let resolved = crate::agent_avatar::resolve_avatar(row);
        self.set_agent_orb(resolved.index, !resolved.inverted);
    }

    pub fn randomize_agent_orb(&mut self) {
        let Some(row) = self.agent_profile() else {
            return;
        };
        let resolved = crate::agent_avatar::resolve_avatar(row);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.subsec_nanos())
            .unwrap_or(0);
        let mut next = (nanos % crate::agent_avatar::AVATAR_COUNT as u32) as u8;
        if next == resolved.index {
            next = ((u16::from(next) + 1) % crate::agent_avatar::AVATAR_COUNT as u16) as u8;
        }
        self.set_agent_orb(next, resolved.inverted);
    }

    pub fn remove_agent_photo(&mut self) {
        self.apply_agent_look(AgentLookPatch::RemovePhoto);
    }

    pub fn upload_agent_photo_path(&mut self, path: PathBuf) {
        if self.agent_busy {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let Some(index) = self.profiles.iter().position(|row| row.name == name) else {
            return;
        };
        let snapshot = self.profiles[index].clone();
        let mut optimistic = snapshot.clone();
        mark_agent_photo_optimistic(&mut optimistic);
        self.profiles[index] = optimistic;
        self.agent_error = None;
        self.agent_busy = true;
        self.agent_seq = self.agent_seq.wrapping_add(1);
        let seq = self.agent_seq;
        if self.demo {
            let result = (|| -> Result<Vec<u8>, String> {
                let metadata = std::fs::metadata(&path)
                    .map_err(|error| format!("Could not read image: {error}"))?;
                if metadata.len() > crate::agent_avatar::MAX_AVATAR_UPLOAD_BYTES as u64 {
                    return Err("Image too large (max 15 MB).".to_owned());
                }
                let bytes = std::fs::read(&path)
                    .map_err(|error| format!("Could not read image: {error}"))?;
                crate::agent_avatar::normalize_avatar_photo(&bytes).map(|(png, _, _)| png)
            })();
            self.agent_busy = false;
            match result {
                Ok(png) => {
                    self.avatar_photos.insert_ready(&name, png);
                }
                Err(error) => {
                    if let Some(slot) = self.profiles.iter_mut().find(|row| row.name == name) {
                        *slot = snapshot;
                    }
                    self.agent_error = Some(format!("Could not save agent photo: {error}"));
                }
            }
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            if let Some(slot) = self.profiles.iter_mut().find(|row| row.name == name) {
                *slot = snapshot;
            }
            self.agent_busy = false;
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes agent photo", move || {
            let result = (|| -> Result<(ProfileRow, Arc<[u8]>), String> {
                let metadata = std::fs::metadata(&path)
                    .map_err(|error| format!("Could not read image: {error}"))?;
                if metadata.len() > crate::agent_avatar::MAX_AVATAR_UPLOAD_BYTES as u64 {
                    return Err("Image too large (max 15 MB).".to_owned());
                }
                let bytes = std::fs::read(&path)
                    .map_err(|error| format!("Could not read image: {error}"))?;
                let (png, _, _) = crate::agent_avatar::normalize_avatar_photo(&bytes)?;
                let data_url = base64_data_url("image/png", &png);
                let patch = AgentLookPatch::Photo {
                    data_url,
                    bytes: Arc::from(png),
                };
                let row = configure_agent_look_blocking(&client, &name, &patch)
                    .map_err(|error| friendly_error(&error))?;
                let bytes = match patch {
                    AgentLookPatch::Photo { bytes, .. } => bytes,
                    _ => unreachable!(),
                };
                Ok((row, bytes))
            })();
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_seq != seq {
                    return;
                }
                s.agent_busy = false;
                match result {
                    Ok((row, bytes)) => {
                        if let Some(slot) = s.profiles.iter_mut().find(|row| row.name == name) {
                            *slot = row;
                        }
                        s.avatar_photos.insert_ready(&name, bytes);
                        s.agent_error = None;
                    }
                    Err(error) => {
                        if let Some(slot) = s.profiles.iter_mut().find(|row| row.name == name) {
                            *slot = snapshot;
                        }
                        s.agent_error = Some(format!("Could not save agent photo: {error}"));
                    }
                }
                tx.instant();
            });
        });
    }

    fn apply_agent_look(&mut self, patch: AgentLookPatch) {
        if self.agent_busy {
            return;
        }
        let Some(name) = self.agent_settings_profile.clone() else {
            return;
        };
        let Some(index) = self.profiles.iter().position(|row| row.name == name) else {
            return;
        };
        let snapshot = self.profiles[index].clone();
        apply_agent_look_optimistic(&mut self.profiles[index], &patch);
        self.agent_error = None;
        if matches!(patch, AgentLookPatch::Title(_))
            && let Some(row) = self.profiles.get(index)
        {
            self.agent_title_draft = TextEdit::new(profile_label_for(row));
        }
        if self.demo {
            if matches!(
                patch,
                AgentLookPatch::Shape { .. } | AgentLookPatch::RemovePhoto
            ) {
                self.avatar_photos.remove(&name);
            }
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.profiles[index] = snapshot;
            self.agent_error = Some("Not connected to a gateway.".to_owned());
            return;
        };
        self.agent_busy = true;
        self.agent_seq = self.agent_seq.wrapping_add(1);
        let seq = self.agent_seq;
        let generation = self.connect_gen;
        let patch_for_ui = patch.clone();
        let _ = rune::task::spawn("hermes agent appearance", move || {
            let result = configure_agent_look_blocking(&client, &name, &patch);
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.agent_seq != seq {
                    return;
                }
                s.agent_busy = false;
                match result {
                    Ok(row) => {
                        if let Some(slot) = s.profiles.iter_mut().find(|row| row.name == name) {
                            *slot = row;
                        }
                        if matches!(
                            patch_for_ui,
                            AgentLookPatch::Shape { .. } | AgentLookPatch::RemovePhoto
                        ) {
                            s.avatar_photos.remove(&name);
                        }
                        if matches!(patch_for_ui, AgentLookPatch::Title(_))
                            && let Some(row) = s.profiles.iter().find(|row| row.name == name)
                        {
                            s.agent_title_draft = TextEdit::new(profile_label_for(row));
                        }
                        s.agent_error = None;
                    }
                    Err(error) => {
                        if let Some(slot) = s.profiles.iter_mut().find(|row| row.name == name) {
                            *slot = snapshot;
                        }
                        s.agent_error =
                            Some(format!("Could not save agent: {}", friendly_error(&error)));
                    }
                }
                tx.instant();
            });
        });
    }

    fn sync_avatar_photos(&mut self) {
        if self.demo {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let generation = self.connect_gen;
        for profile in self.profiles.clone() {
            let resolved = crate::agent_avatar::resolve_avatar(&profile);
            if !resolved.wants_photo || self.avatar_photos.contains(&profile.name) {
                continue;
            }
            let name = profile.name.clone();
            self.avatar_photos.mark_loading(&name);
            let client = client.clone();
            let handle = handle.clone();
            let _ = rune::task::spawn("hermes agent avatar asset", move || {
                let result = client
                    .request_for_profile(
                        &name,
                        "profiles.get_asset",
                        profile_get_asset_params(&name, "avatar"),
                    )
                    .and_then(|value| {
                        parse_value::<ProfilesGetAssetResult>(value, "profiles.get_asset")
                    });
                let bytes = match result {
                    Ok(asset) if asset.found => asset
                        .data
                        .as_deref()
                        .filter(|data| crate::agent_avatar::is_safe_avatar_data_url(data))
                        .and_then(|data| decode_data_url(data).ok()),
                    _ => None,
                };
                handle.update(move |s, tx| {
                    if s.connect_gen != generation {
                        return;
                    }
                    match bytes {
                        Some(bytes) => s.avatar_photos.insert_ready(&name, bytes),
                        None => s
                            .avatar_photos
                            .insert_failed(&name, "No avatar asset available".to_owned()),
                    }
                    tx.instant();
                });
            });
        }
    }

    pub fn attachments_ready(&self) -> bool {
        self.attachments
            .iter()
            .all(|attachment| !attachment.loading && attachment.error.is_none())
    }

    pub fn add_attachment_paths(&mut self, paths: &[PathBuf]) {
        if self.busy {
            self.note = Some("Finish the current turn before attaching files.".to_owned());
            return;
        }
        for path in paths {
            self.add_attachment_path(path.clone());
        }
    }

    fn add_attachment_path(&mut self, path: PathBuf) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        if name.trim().is_empty() {
            return;
        }
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => {
                self.note = Some(format!("{name} is not a file."));
                return;
            }
            Err(error) => {
                self.note = Some(format!("Could not read {name}: {error}"));
                return;
            }
        };
        let policy = crate::media::AttachmentPolicy {
            profile: Some(self.profile.clone()),
            ..crate::media::AttachmentPolicy::default()
        };
        if let Err(error) = policy.validate(&name, metadata.len() as usize, Some(&self.profile)) {
            self.note = Some(format!("{name}: {error}"));
            return;
        }
        let kind = if crate::media::is_image_path(&name) {
            AttachmentKind::Image
        } else {
            AttachmentKind::File
        };
        self.next_attachment_id += 1;
        let id = self.next_attachment_id;
        let preview_key = format!("attachment:{id}");
        self.attachments.push(ComposerAttachment {
            id,
            name: name.clone(),
            kind,
            bytes: None,
            loading: true,
            error: None,
        });
        if let Some(handle) = self.handle.clone() {
            let path_for_read = path.clone();
            let _ = rune::task::spawn("hermes attachment read", move || {
                let result = std::fs::read(&path_for_read)
                    .map_err(|error| format!("Could not read {name}: {error}"));
                handle.update(move |s, tx| {
                    let Some(attachment) = s
                        .attachments
                        .iter_mut()
                        .find(|attachment| attachment.id == id)
                    else {
                        return;
                    };
                    attachment.loading = false;
                    match result {
                        Ok(bytes) if bytes.len() <= MAX_ATTACHMENT_BYTES => {
                            let bytes: Arc<[u8]> = bytes.into();
                            if crate::media::is_supported_image_bytes(&bytes) {
                                attachment.kind = AttachmentKind::Image;
                            }
                            if attachment.kind == AttachmentKind::Image {
                                s.media.insert_ready(&preview_key, bytes.clone());
                            }
                            attachment.bytes = Some(bytes);
                            attachment.error = None;
                        }
                        Ok(_) => {
                            attachment.error = Some(format!(
                                "{} is too large (limit {} MB).",
                                attachment.name,
                                MAX_ATTACHMENT_BYTES / (1024 * 1024)
                            ));
                        }
                        Err(error) => attachment.error = Some(error),
                    }
                    tx.instant();
                });
            });
        } else {
            // No app loop (headless tests): read synchronously so fixtures stay deterministic.
            match std::fs::read(&path) {
                Ok(bytes) if bytes.len() <= MAX_ATTACHMENT_BYTES => {
                    let bytes: Arc<[u8]> = bytes.into();
                    let image = kind == AttachmentKind::Image
                        || crate::media::is_supported_image_bytes(&bytes);
                    if image {
                        self.media.insert_ready(&preview_key, bytes.clone());
                    }
                    if let Some(attachment) = self
                        .attachments
                        .iter_mut()
                        .find(|attachment| attachment.id == id)
                    {
                        if image {
                            attachment.kind = AttachmentKind::Image;
                        }
                        attachment.bytes = Some(bytes);
                        attachment.loading = false;
                    }
                }
                Ok(_) => {
                    if let Some(attachment) = self
                        .attachments
                        .iter_mut()
                        .find(|attachment| attachment.id == id)
                    {
                        attachment.loading = false;
                        attachment.error = Some(format!(
                            "{name} is too large (limit {} MB).",
                            MAX_ATTACHMENT_BYTES / (1024 * 1024)
                        ));
                    }
                }
                Err(error) => {
                    if let Some(attachment) = self
                        .attachments
                        .iter_mut()
                        .find(|attachment| attachment.id == id)
                    {
                        attachment.loading = false;
                        attachment.error = Some(format!("Could not read {name}: {error}"));
                    }
                }
            }
        }
    }

    pub fn add_attachment_bytes(&mut self, name: String, bytes: Vec<u8>) {
        if self.busy {
            self.note = Some("Finish the current turn before attaching files.".to_owned());
            return;
        }
        if bytes.is_empty() {
            return;
        }
        let policy = crate::media::AttachmentPolicy {
            profile: Some(self.profile.clone()),
            ..crate::media::AttachmentPolicy::default()
        };
        if let Err(error) = policy.validate(&name, bytes.len(), Some(&self.profile)) {
            self.note = Some(format!("{name}: {error}"));
            return;
        }
        let kind = if crate::media::is_image_path(&name)
            || crate::media::is_supported_image_bytes(&bytes)
        {
            AttachmentKind::Image
        } else {
            AttachmentKind::File
        };
        self.next_attachment_id += 1;
        let id = self.next_attachment_id;
        let preview_key = format!("attachment:{id}");
        let bytes: Arc<[u8]> = bytes.into();
        if kind == AttachmentKind::Image {
            self.media.insert_ready(&preview_key, bytes.clone());
        }
        self.attachments.push(ComposerAttachment {
            id,
            name,
            kind,
            bytes: Some(bytes),
            loading: false,
            error: None,
        });
    }

    pub fn add_pasted_image(&mut self, bytes: Vec<u8>) {
        let next = self.next_attachment_id + 1;
        self.add_attachment_bytes(format!("pasted-image-{next}.png"), bytes);
    }

    pub fn remove_attachment(&mut self, id: u64) {
        if let Some(attachment) = self
            .attachments
            .iter()
            .find(|attachment| attachment.id == id)
        {
            let preview_key = attachment.preview_key();
            self.media.remove(&preview_key);
        }
        self.attachments.retain(|attachment| attachment.id != id);
    }

    fn upload_attachments(&self) -> Vec<AttachmentUpload> {
        self.attachments
            .iter()
            .filter_map(|attachment| {
                attachment.bytes.as_ref().map(|bytes| AttachmentUpload {
                    name: attachment.name.clone(),
                    kind: attachment.kind,
                    bytes: bytes.clone(),
                })
            })
            .collect()
    }

    /// Write the original bytes of a ready chat image to `path` after the Save dialog.
    pub fn save_media_image(&mut self, source: &str, path: &std::path::Path) {
        let Some(bytes) = self.media.image_bytes(source) else {
            self.error = Some("That image is no longer available to download.".to_owned());
            return;
        };
        match std::fs::write(path, bytes.as_ref()) {
            Ok(()) => {
                self.error = None;
                self.note = Some(format!("Image saved to {}", path.display()));
            }
            Err(error) => {
                self.error = Some(format!("Could not save image: {error}"));
            }
        }
    }

    /// Fetch an embedded chat file (or decode a data URL) and write it to `path` after the save
    /// dialog. Local/detached states save synchronously; attached app states fetch off the UI
    /// thread so remote `/api/fs/read-data-url` requests never block the view.
    pub fn download_media_asset(&mut self, source: &str, path: &std::path::Path) {
        let source = source.trim().to_owned();
        let path = path.to_path_buf();
        if source.starts_with("data:") {
            match decode_data_url(&source) {
                Ok(bytes) => self.finish_media_download(Ok(bytes), &path),
                Err(error) => {
                    self.error = Some(format!("Could not decode embedded file: {error}"));
                }
            }
            return;
        }
        let session_id = self
            .selected
            .clone()
            .or_else(|| self.runtime_session.clone());
        let profile = self.profile.clone();
        let route = self.route_for_media_profile(&profile);
        let demo_endpoint = self.demo.then(|| self.endpoint.clone());
        if let Some(handle) = self.handle.clone() {
            let source_for_fetch = source.clone();
            let profile_for_task = profile.clone();
            let generation = self.connect_gen;
            let _ = rune::task::spawn("hermes media download", move || {
                let result = match route {
                    Some(route) => {
                        route.read_media(&source_for_fetch, session_id.as_deref(), Some(&profile))
                    }
                    None => match demo_endpoint {
                        Some(endpoint) => read_gateway_media_for(
                            &endpoint,
                            &source_for_fetch,
                            session_id.as_deref(),
                            Some(&profile_for_task),
                        ),
                        None if crate::media::is_external_url(&source_for_fetch) => {
                            hermes_protocol::fetch_external_media(&source_for_fetch)
                        }
                        None => Err(ProtocolError::Config(
                            "No live connection for this profile.".to_owned(),
                        )),
                    },
                };
                handle.update(move |s, tx| {
                    if s.connect_gen != generation {
                        return;
                    }
                    s.finish_media_download(result, &path);
                    tx.instant();
                });
            });
            return;
        }
        let result = match route {
            Some(route) => route.read_media(&source, session_id.as_deref(), Some(&profile)),
            None => match demo_endpoint {
                Some(endpoint) => read_gateway_media_for(
                    &endpoint,
                    &source,
                    session_id.as_deref(),
                    Some(&profile),
                ),
                None if crate::media::is_external_url(&source) => {
                    hermes_protocol::fetch_external_media(&source)
                }
                None => Err(ProtocolError::Config(
                    "No live connection for this profile.".to_owned(),
                )),
            },
        };
        self.finish_media_download(result, &path);
    }

    fn finish_media_download(
        &mut self,
        result: Result<Vec<u8>, ProtocolError>,
        path: &std::path::Path,
    ) {
        match result {
            Ok(bytes) => match std::fs::write(path, &bytes) {
                Ok(()) => {
                    self.error = None;
                    self.note = Some(format!("File saved to {}", path.display()));
                }
                Err(error) => {
                    self.error = Some(format!("Could not save file: {error}"));
                }
            },
            Err(error) => {
                self.error = Some(format!(
                    "Could not download file: {}",
                    friendly_error(&error)
                ));
            }
        }
    }

    /// Attach Rune's repaint waker to the inline media image cache (called by app setup).
    /// The cache decodes asynchronously, so also wake the UI state to invalidate memoized
    /// placeholders once decoding finishes.
    pub fn attach_media_waker(&mut self, waker: rune::Waker) {
        self.app_waker = Some(waker.clone());
        let media_handle = self.handle.clone();
        let media_base = waker.clone();
        let media_waker: rune::Waker = Arc::new(move || {
            media_base();
            if let Some(handle) = media_handle.clone() {
                handle.update(|s, tx| {
                    s.media.note_decode();
                    tx.instant();
                });
            }
        });
        self.media.attach_waker(media_waker);

        let avatar_handle = self.handle.clone();
        let avatar_waker: rune::Waker = Arc::new(move || {
            waker();
            if let Some(handle) = avatar_handle.clone() {
                handle.update(|s, tx| {
                    s.avatar_photos.note_decode();
                    tx.instant();
                });
            }
        });
        self.avatar_photos.attach_waker(avatar_waker);
        self.start_updater();
    }

    /// Start background fetches for image `MEDIA:` directives and tool-action images in the
    /// current transcript.
    pub fn sync_media(&mut self) {
        if self.suppress_side_effects {
            return;
        }
        let current_session = self
            .selected
            .clone()
            .or_else(|| self.runtime_session.clone());
        let current_profile = self.profile.clone();
        let mut paths: Vec<(String, Option<String>, String)> = Vec::new();
        let mut playable = Vec::new();
        for tab in &self.right_sidebar_tabs {
            let RightSidebarTab::Image {
                source,
                session_id,
                profile,
                ..
            } = tab
            else {
                continue;
            };
            let reloadable = !source.starts_with("attachment:")
                && (crate::media::is_external_url(source)
                    || crate::media::is_image_path(source)
                    || source.starts_with("data:image/"));
            if !reloadable {
                if !self.media.contains(source) {
                    self.media
                        .insert_failed(source, "Image unavailable.".to_owned());
                }
                continue;
            }
            if !paths.iter().any(|(existing, _, _)| existing == source) {
                paths.push((source.clone(), session_id.clone(), profile.clone()));
            }
        }
        for entry in self.timeline.entries() {
            if entry.role == hermes_protocol::EntryRole::Assistant {
                for block in crate::markdown::parse_blocks(&entry.text) {
                    match block {
                        crate::markdown::Block::Media { path }
                            if crate::media::is_image_path(&path)
                                && !paths.iter().any(|(existing, _, _)| existing == &path) =>
                        {
                            paths.push((path, current_session.clone(), current_profile.clone()));
                        }
                        crate::markdown::Block::Media { path }
                            if (crate::media::is_audio_path(&path)
                                || crate::media::is_video_path(&path))
                                && !playable.contains(&path) =>
                        {
                            playable.push(path);
                        }
                        crate::markdown::Block::Image { url, .. }
                            if (crate::media::is_external_url(&url)
                                || crate::media::is_image_path(&url)
                                || url.starts_with("data:image/"))
                                && !paths.iter().any(|(existing, _, _)| existing == &url) =>
                        {
                            paths.push((url, current_session.clone(), current_profile.clone()));
                        }
                        crate::markdown::Block::Preview { target, .. }
                            if crate::media::is_image_path(&target)
                                && !paths.iter().any(|(existing, _, _)| existing == &target) =>
                        {
                            paths.push((target, current_session.clone(), current_profile.clone()));
                        }
                        _ => {}
                    }
                }
            } else if entry.role == hermes_protocol::EntryRole::Tool {
                if let Some(source) = crate::tool_content::image_source(entry)
                    && (crate::media::is_image_path(&source) || source.starts_with("data:image/"))
                    && !paths.iter().any(|(existing, _, _)| existing == &source)
                {
                    paths.push((source, current_session.clone(), current_profile.clone()));
                }
            } else if entry.role == hermes_protocol::EntryRole::User {
                for source in &entry.attachment_previews {
                    if !source.is_empty()
                        && !source.starts_with("attachment:")
                        && !paths.iter().any(|(existing, _, _)| existing == source)
                    {
                        paths.push((
                            source.clone(),
                            current_session.clone(),
                            current_profile.clone(),
                        ));
                    }
                }
            }
        }
        let source_policy = crate::media::AttachmentPolicy::default();
        for (path, session_id, profile) in paths {
            if self.media.contains(&path) {
                continue;
            }
            if let Err(error) = source_policy.validate_media_source(&path) {
                self.media.insert_failed(&path, error.to_string());
                continue;
            }
            if path.starts_with("data:image/") {
                match hermes_protocol::decode_data_url(&path) {
                    Ok(bytes) => self.media.insert_ready(&path, bytes),
                    Err(error) => self
                        .media
                        .insert_failed(&path, format!("Could not decode image data: {error}")),
                }
                continue;
            }
            self.media.mark_loading(&path);
            let Some(handle) = self.handle.clone() else {
                continue;
            };
            let route = self.route_for_media_profile(&profile);
            let demo_endpoint = self.demo.then(|| self.endpoint.clone());
            let source = path.clone();
            let _ = rune::task::spawn("hermes inline media", move || {
                let result = match route {
                    Some(route) => route.read_media(&source, session_id.as_deref(), Some(&profile)),
                    None => match demo_endpoint {
                        Some(endpoint) => read_gateway_media_for(
                            &endpoint,
                            &source,
                            session_id.as_deref(),
                            Some(&profile),
                        ),
                        None if crate::media::is_external_url(&source) => {
                            hermes_protocol::fetch_external_media(&source)
                        }
                        None => Err(ProtocolError::Config(
                            "No live connection for this profile.".to_owned(),
                        )),
                    },
                };
                handle.update(move |s, tx| {
                    match result {
                        Ok(bytes) => s.media.insert_ready(&source, bytes),
                        Err(error) => {
                            s.media.insert_failed(&source, friendly_error(&error));
                        }
                    }
                    tx.instant();
                });
            });
        }
        for path in playable {
            if self.media_players.contains_key(&path) {
                continue;
            }
            let Some(local) = local_media_path(&path) else {
                continue;
            };
            if !std::path::Path::new(&local).is_file() {
                continue;
            }
            let source: rune::MediaSource = local.into();
            let clip = if crate::media::is_audio_path(&path) {
                rune::Player::audio(source)
            } else {
                rune::Player::new(source)
            };
            if let Some(base) = &self.app_waker {
                let handle = self.handle.clone();
                let base = base.clone();
                let waker: rune::Waker = Arc::new(move || {
                    base();
                    if let Some(handle) = handle.clone() {
                        handle.update(|s, tx| {
                            s.media.note_decode();
                            tx.instant();
                        });
                    }
                });
                clip.set_waker(waker);
            }
            self.media_players.insert(path, clip);
        }
    }

    /// Stable fingerprint of the inline audio/video players for view memo invalidation.
    pub fn media_players_signature(&self) -> Vec<(String, bool)> {
        let mut rows: Vec<(String, bool)> = self
            .media_players
            .iter()
            .map(|(source, player)| (source.clone(), player.is_playing()))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    /// Toggle inline audio/video playback for a media path.
    pub fn toggle_media_player(&mut self, source: &str) {
        let Some(player) = self.media_players.get(source) else {
            return;
        };
        if player.is_playing() {
            player.pause();
        } else {
            player.play();
        }
    }

    /// Restart an inline audio/video player from the beginning.
    pub fn restart_media_player(&mut self, source: &str) {
        let Some(player) = self.media_players.get(source) else {
            return;
        };
        player.seek(0.0);
        player.play();
    }

    /// The gateway's compact `session.history` projection omits most tool result bodies. Fetch
    /// raw REST transcript rows for the selected session and attach their `content` to tool
    /// entries that still have no result (for example image-analysis text and terminal output).
    /// Best effort: failures leave the projected transcript intact.
    fn request_transcript_results(&mut self, session_id: &str) {
        if self.demo
            || !self.timeline.entries().iter().any(|entry| {
                entry.role == hermes_protocol::EntryRole::Tool && entry.result.is_none()
            })
        {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let profile = self.profile.clone();
        let profile_home = self
            .profiles
            .iter()
            .find(|row| row.name == profile)
            .map(|row| row.path.trim().to_owned())
            .filter(|path| !path.is_empty());
        let rest_profile = (profile != "default").then_some(profile.as_str());
        let Some(route) = self.route_for_profile(&profile) else {
            return;
        };
        if route.is_local_attach()
            && !route.local_rest_allowed(rest_profile, profile_home.as_deref())
        {
            return;
        }
        let generation = self.connect_gen;
        let history_seq = self.history_seq;
        let requested = session_id.to_owned();
        let mut path = format!(
            "/api/sessions/{}/messages?limit=500&order=latest&include_compacted=true&tool_preview_chars=65536",
            encode_path_segment(&requested)
        );
        if profile != "default" {
            path.push_str("&profile=");
            path.push_str(&encode_path_segment(&profile));
        }
        let _ = rune::task::spawn("hermes transcript results", move || {
            let result = route
                .profile_rest(profile_home.as_deref(), "GET", &path, None)
                .and_then(|value| parse_value::<SessionMessagesResult>(value, "session.messages"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.history_seq != history_seq
                    || s.selected.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                if let Ok(page) = result
                    && s.timeline.apply_tool_results(&page.messages)
                {
                    s.sync_media();
                    tx.instant();
                }
            });
        });
    }

    /// Best-effort read of the selected session's stored transcript rows for reconciling prompts
    /// submitted by another client. Runs off the UI thread; failures leave the live timeline alone.
    fn refresh_external_transcript(&mut self, insert_at: Option<usize>) {
        if self.demo || self.phase != Phase::Ready {
            return;
        }
        let Some(requested) = self.selected.clone() else {
            return;
        };
        let profile = self.profile.clone();
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let Some(client) = self.client_for_profile(&profile) else {
            return;
        };
        let route = self.route_for_profile(&profile);
        let profile_home = self
            .profiles
            .iter()
            .find(|row| row.name == profile)
            .map(|row| row.path.trim().to_owned())
            .filter(|path| !path.is_empty());
        let generation = self.connect_gen;
        let history_seq = self.history_seq;
        self.transcript_refresh_seq = self.transcript_refresh_seq.wrapping_add(1);
        let refresh_seq = self.transcript_refresh_seq;
        let _ = rune::task::spawn("hermes external transcript refresh", move || {
            let messages = match route
                .as_ref()
                .ok_or_else(|| {
                    ProtocolError::Config("No live connection for this profile.".to_owned())
                })
                .and_then(|route| {
                    fetch_session_messages(route, &profile, profile_home.as_deref(), &requested)
                }) {
                Ok(page) => page.messages,
                Err(_) => client
                    .request("session.resume", reattach_session_params(&requested))
                    .and_then(|value| parse_value::<SessionResumeResult>(value, "session.resume"))
                    .map(|snapshot| snapshot.messages)
                    .unwrap_or_default(),
            };
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.history_seq != history_seq
                    || s.transcript_refresh_seq != refresh_seq
                    || s.selected.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                if s.timeline.merge_user_messages(&messages, insert_at) {
                    s.sync_media();
                    tx.instant();
                }
            });
        });
    }

    fn reset_event_replay(&mut self) {
        self.last_event_seq = None;
        self.replay_epoch = None;
        self.replay_seq = self.replay_seq.wrapping_add(1);
        self.transcript_refresh_seq = self.transcript_refresh_seq.wrapping_add(1);
        self.buffering_events = false;
        self.buffered_events.clear();
        self.replay_gap_pending = false;
        self.applying_replay = false;
        self.own_prompt_pending = false;
        self.external_turn = false;
        self.external_turn_insert_at = None;
    }

    fn reset_session_policy_state(&mut self) {
        self.reasoning_effort.clear();
        self.reasoning_effort_wire.clear();
        self.fast_mode = false;
        self.service_tier.clear();
        self.model_options_open = false;
        self.model_option_busy = false;
        self.pending_model_confirmation = None;
        self.session_menu_open = false;
        self.reset_event_replay();
    }

    /// Start connecting once the first frame exists. No-op in demo/scene states. The first
    /// dial waits briefly so the Connecting placeholder and spinner are actually visible on
    /// startup even when the gateway answers in a few hundred milliseconds.
    pub fn begin(&mut self) {
        if self.demo || self.phase == Phase::Ready {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            self.start_connect();
            return;
        };
        let generation = self.connect_gen;
        let _ = rune::task::spawn_after(
            "hermes connecting splash",
            Duration::from_millis(700),
            move || {
                handle.update(move |s, tx| {
                    if s.connect_gen == generation
                        && !s.demo
                        && s.phase == Phase::Connecting
                        && s.client.is_none()
                    {
                        s.start_connect();
                        tx.instant();
                    }
                });
            },
        );
    }

    /// Monotonic epoch for the displayed transcript. It changes when the user switches session or
    /// starts a new chat, so the view remounts the scroll viewport at the bottom.
    pub fn transcript_epoch(&self) -> u64 {
        self.history_seq
    }

    /// First timeline entry currently rendered. The recent tail paints first and older entries
    /// are prepended in chunks by background timer updates, keeping the UI responsive.
    pub(crate) fn transcript_render_start(&self) -> usize {
        if self.transcript_render_from < self.timeline.entries().len() {
            self.transcript_render_from
        } else {
            0
        }
    }

    /// Seed the progressive render window with the newest entries (without splitting a tool or
    /// reasoning work group) after a transcript is loaded. Older entries are then revealed by
    /// scheduled chunks until the whole transcript is mounted.
    pub(crate) fn seed_transcript_render_window(&mut self) {
        self.reset_transcript_render_window();
        let start = {
            let entries = self.timeline.entries();
            if entries.len() <= TRANSCRIPT_RENDER_TAIL_ENTRIES {
                return;
            }
            let requested = entries.len() - TRANSCRIPT_RENDER_TAIL_ENTRIES;
            Self::align_transcript_window_start(entries, requested)
        };
        if start == 0 {
            return;
        }
        self.transcript_render_from = start;
        self.schedule_transcript_render_chunk();
    }

    fn align_transcript_window_start(entries: &[Entry], requested: usize) -> usize {
        let mut start = requested.min(entries.len());
        let is_work = |role| {
            matches!(
                role,
                hermes_protocol::EntryRole::Tool | hermes_protocol::EntryRole::Reasoning
            )
        };
        while start > 0
            && start < entries.len()
            && is_work(entries[start].role)
            && is_work(entries[start - 1].role)
        {
            start -= 1;
        }
        start
    }

    fn reset_transcript_render_window(&mut self) {
        self.transcript_render_seq = self.transcript_render_seq.wrapping_add(1);
        self.transcript_render_from = 0;
        self.transcript_render_scheduled = false;
    }

    /// Reveal the next chunk of older entries. Returns true when the window changed.
    pub(crate) fn advance_transcript_render_window(&mut self) -> bool {
        if self.transcript_render_from == 0 {
            return false;
        }
        let len = self.timeline.entries().len();
        if self.transcript_render_from >= len {
            self.transcript_render_from = 0;
            return true;
        }
        let next = self
            .transcript_render_from
            .saturating_sub(TRANSCRIPT_RENDER_CHUNK_ENTRIES);
        let aligned = {
            let entries = self.timeline.entries();
            Self::align_transcript_window_start(entries, next)
        };
        let aligned = if aligned == self.transcript_render_from {
            0
        } else {
            aligned
        };
        self.transcript_render_from = aligned;
        true
    }

    fn schedule_transcript_render_chunk(&mut self) {
        if self.transcript_render_scheduled || self.transcript_render_from == 0 {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let seq = self.transcript_render_seq;
        self.transcript_render_scheduled = true;
        let spawned = rune::task::spawn_after(
            "hermes transcript render chunk",
            Duration::from_millis(TRANSCRIPT_RENDER_CHUNK_DELAY_MS),
            move || {
                handle.update(move |s, tx| {
                    if s.transcript_render_seq != seq || !s.transcript_render_scheduled {
                        return;
                    }
                    s.transcript_render_scheduled = false;
                    if s.advance_transcript_render_window() {
                        s.schedule_transcript_render_chunk();
                        tx.instant();
                    }
                });
            },
        );
        if spawned.is_err() {
            self.transcript_render_scheduled = false;
            // No scheduler available: fail open and show the full transcript synchronously.
            self.transcript_render_from = 0;
        }
    }

    pub fn tool_group_expanded(&self, group_id: &str) -> bool {
        self.expanded_tool_groups.contains(group_id)
    }

    pub fn toggle_tool_group(&mut self, group_id: &str) {
        if !self.expanded_tool_groups.remove(group_id) {
            self.expanded_tool_groups.insert(group_id.to_owned());
            if self
                .tool_action_preview
                .as_ref()
                .is_some_and(|preview| preview.group_key == group_id)
            {
                self.clear_tool_action_preview();
            }
        }
    }

    pub fn tool_action_expanded(&self, action_id: &str) -> bool {
        self.expanded_tool_actions.contains(action_id)
    }

    pub fn toggle_tool_action(&mut self, action_id: &str) {
        if !self.expanded_tool_actions.remove(action_id) {
            self.expanded_tool_actions.insert(action_id.to_owned());
        }
    }

    pub fn process_notice_expanded(&self, notice_id: &str) -> bool {
        self.expanded_process_notices.contains(notice_id)
    }

    pub fn toggle_process_notice(&mut self, notice_id: &str) {
        if !self.expanded_process_notices.remove(notice_id) {
            self.expanded_process_notices.insert(notice_id.to_owned());
        }
    }

    /// Thought rows start collapsed by default (including while streaming) and remember an
    /// explicit expansion by the user.
    pub fn thought_expanded(&self, thought_id: &str) -> bool {
        self.thought_expansion
            .get(thought_id)
            .copied()
            .unwrap_or(false)
    }

    pub fn toggle_thought(&mut self, thought_id: &str) {
        let next = !self.thought_expanded(thought_id);
        self.thought_expansion.insert(thought_id.to_owned(), next);
    }

    pub(crate) fn stream_reveal_key_for(&self, entry_id: &str) -> String {
        format!("{}:{}", self.transcript_epoch(), entry_id)
    }

    /// Visible streaming prefix: buffered text is revealed one source line at a time.
    pub fn stream_visible_text<'a>(&self, entry: &'a Entry) -> &'a str {
        let key = self.stream_reveal_key_for(&entry.id);
        match self.stream_reveal.get(&key) {
            Some(state) => stream_line_prefix(&entry.text, state.visible_lines),
            None => &entry.text,
        }
    }

    pub fn stream_revealing(&self, entry: &Entry) -> bool {
        self.stream_reveal
            .contains_key(&self.stream_reveal_key_for(&entry.id))
    }

    pub fn stream_reveal_line(&self, entry: &Entry) -> Option<usize> {
        self.stream_reveal
            .get(&self.stream_reveal_key_for(&entry.id))
            .map(|state| state.visible_lines)
    }

    fn sync_stream_reveal(&mut self) {
        let epoch = self.transcript_epoch();
        let candidates: Vec<(String, bool, usize)> = self
            .timeline
            .entries()
            .iter()
            .filter(|entry| {
                entry.role == hermes_protocol::EntryRole::Assistant && !entry.text.is_empty()
            })
            .map(|entry| {
                (
                    format!("{epoch}:{}", entry.id),
                    entry.streaming,
                    stream_line_count(&entry.text),
                )
            })
            .collect();
        let tracked: Vec<(String, bool, usize)> = candidates
            .into_iter()
            .filter(|(key, streaming, _)| *streaming || self.stream_reveal.contains_key(key))
            .collect();
        self.stream_reveal.retain(|key, state| {
            let Some((_, streaming, target)) = tracked.iter().find(|(k, _, _)| k == key) else {
                return false;
            };
            state.target_lines = *target;
            if state.visible_lines > *target {
                state.visible_lines = *target;
            }
            *streaming || state.visible_lines < state.target_lines
        });
        let mut to_schedule = Vec::new();
        for (key, streaming, target) in tracked {
            if !streaming && !self.stream_reveal.contains_key(&key) {
                continue;
            }
            let state = self.stream_reveal.entry(key.clone()).or_default();
            state.target_lines = target;
            if state.visible_lines == 0 && target > 0 {
                state.visible_lines = 1;
            }
            if state.visible_lines > target {
                state.visible_lines = target;
            }
            if state.visible_lines < target && !state.scheduled {
                state.scheduled = true;
                to_schedule.push(key);
            }
        }
        for key in to_schedule {
            self.spawn_stream_reveal_timer(key);
        }
    }

    fn spawn_stream_reveal_timer(&mut self, key: String) {
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let _ = rune::task::spawn_after(
            "hermes reveal stream line",
            Duration::from_millis(45),
            move || {
                handle.update(move |s, tx| {
                    if s.reveal_next_stream_line(&key) {
                        tx.animated();
                    }
                });
            },
        );
    }

    pub(crate) fn reveal_next_stream_line(&mut self, key: &str) -> bool {
        let streaming = self
            .timeline
            .entries()
            .iter()
            .find(|entry| {
                entry.role == hermes_protocol::EntryRole::Assistant
                    && self.stream_reveal_key_for(&entry.id) == key
            })
            .map(|entry| entry.streaming);
        let Some(state) = self.stream_reveal.get_mut(key) else {
            return false;
        };
        state.scheduled = false;
        if state.visible_lines >= state.target_lines {
            let remove = streaming == Some(false);
            if remove {
                self.stream_reveal.remove(key);
            }
            return false;
        }
        state.visible_lines += 1;
        let more = state.visible_lines < state.target_lines;
        let finished = !more && streaming == Some(false);
        if more {
            state.scheduled = true;
        }
        if finished {
            self.stream_reveal.remove(key);
        }
        if more {
            self.spawn_stream_reveal_timer(key.to_owned());
        }
        true
    }

    pub fn clear_tool_action_preview(&mut self) {
        if self.tool_action_preview.take().is_some() {
            self.tool_action_preview_seq = self.tool_action_preview_seq.wrapping_add(1);
        }
    }

    /// The live-action preview if it has not expired yet.
    pub fn active_tool_action_preview(&self, now: f64) -> Option<&ToolActionPreviewState> {
        self.tool_action_preview
            .as_ref()
            .filter(|preview| preview.expires_at > now)
    }

    /// Hide an expired live-action preview. Returns true when state changed.
    #[cfg(test)]
    pub fn expire_tool_action_preview_at(&mut self, now: f64) -> bool {
        let Some(seq) = self.tool_action_preview.as_ref().map(|preview| preview.seq) else {
            return false;
        };
        self.expire_tool_action_preview(seq, now)
    }

    fn expire_tool_action_preview(&mut self, seq: u64, now: f64) -> bool {
        let Some(preview) = self.tool_action_preview.as_ref() else {
            return false;
        };
        if preview.seq != seq || now < preview.expires_at {
            return false;
        }
        self.tool_action_preview = None;
        true
    }

    fn arm_tool_action_preview(&mut self, entry_id: String, group_key: String, now: f64) {
        self.tool_action_preview_seq = self.tool_action_preview_seq.wrapping_add(1);
        let seq = self.tool_action_preview_seq;
        let expires_at = now + TOOL_ACTION_PREVIEW_SECS;
        self.tool_action_preview = Some(ToolActionPreviewState {
            entry_id,
            group_key,
            expires_at,
            seq,
        });
        if let Some(handle) = self.handle.clone() {
            let delay = Duration::from_secs_f64(TOOL_ACTION_PREVIEW_SECS.max(0.0));
            let _ = rune::task::spawn_after("hermes hide tool action preview", delay, move || {
                handle.update(move |s, tx| {
                    if s.expire_tool_action_preview(seq, unix_now()) {
                        tx.animated();
                    }
                });
            });
        }
    }

    fn note_live_tool_preview(&mut self, event: &GatewayEvent, now: f64) {
        if !matches!(
            event.kind.as_str(),
            "tool.start" | "tool.progress" | "tool.complete"
        ) {
            return;
        }
        let Some(tool_id) = event.payload.get("tool_id").and_then(Value::as_str) else {
            return;
        };
        let (entry_id, group_key) = {
            let entries = self.timeline.entries();
            let Some(entry_index) = entries.iter().rposition(|entry| {
                entry.role == hermes_protocol::EntryRole::Tool && entry.id == tool_id
            }) else {
                return;
            };
            let mut group_start = entry_index;
            while group_start > 0
                && entries[group_start - 1].role == hermes_protocol::EntryRole::Tool
            {
                group_start -= 1;
            }
            let group_key = format!("{}:{}", self.transcript_epoch(), entries[group_start].id);
            (entries[entry_index].id.clone(), group_key)
        };
        if self.tool_group_expanded(&group_key) {
            return;
        }
        self.arm_tool_action_preview(entry_id, group_key, now);
    }

    /// True while waiting between automatic reconnect attempts for a previously selected session.
    pub fn is_waiting_to_reconnect(&self) -> bool {
        self.phase == Phase::Connecting && self.pending_resume && !self.demo
    }

    fn endpoint_for_saved_connection(
        &self,
        saved: &crate::preferences::SavedConnection,
    ) -> Endpoint {
        if saved.kind == "local" {
            return Endpoint::LocalAttach { hermes_bin: None };
        }
        let secrets = self.connection_secrets.get(&saved.id);
        Endpoint::Remote {
            url: saved.url.clone().unwrap_or_default(),
            token: secrets.and_then(|secrets| secrets.token.clone()),
            headers: secrets
                .map(|secrets| secrets.headers.clone())
                .unwrap_or_default(),
        }
    }

    pub fn open_add_connection(&mut self) {
        self.connection_dialog_open = true;
        self.connection_editing_id = None;
        self.connection_form_label = TextEdit::new("");
        self.connection_form_url = TextEdit::new("");
        self.connection_form_kind = "remote".to_owned();
        self.connection_form_auth = "token".to_owned();
        self.connection_form_token = TextEdit::new("").secure();
        self.connection_form_headers = TextEdit::new("").secure();
        self.connection_form_profile = TextEdit::new("");
        self.connection_form_error = None;
        self.connection_status = None;
        self.connection_error = None;
    }

    pub fn open_edit_connection(&mut self, id: &str) {
        let Some(saved) = self
            .saved_connections
            .iter()
            .find(|saved| saved.id == id)
            .cloned()
        else {
            self.connection_error = Some("That saved connection no longer exists.".to_owned());
            return;
        };
        self.connection_dialog_open = true;
        self.connection_editing_id = Some(saved.id);
        self.connection_form_label = TextEdit::new(saved.label);
        self.connection_form_url = TextEdit::new(saved.url.unwrap_or_default());
        self.connection_form_kind = saved.kind;
        self.connection_form_auth = if saved.auth_mode.is_empty() {
            "password".to_owned()
        } else {
            saved.auth_mode
        };
        // Secrets are never shown back into the form; leaving them blank keeps the in-memory value.
        self.connection_form_token = TextEdit::new("").secure();
        self.connection_form_headers = TextEdit::new("").secure();
        self.connection_form_profile = TextEdit::new(saved.default_profile.unwrap_or_default());
        self.connection_form_error = None;
        self.connection_status = None;
        self.connection_error = None;
    }

    pub fn cancel_connection_dialog(&mut self) {
        self.connection_dialog_open = false;
        self.connection_editing_id = None;
        self.connection_form_token = TextEdit::new("").secure();
        self.connection_form_headers = TextEdit::new("").secure();
        self.connection_form_error = None;
    }

    pub fn set_connection_form_kind(&mut self, kind: &str) {
        self.connection_form_kind = if kind.eq_ignore_ascii_case("local") {
            "local".to_owned()
        } else {
            "remote".to_owned()
        };
        self.connection_form_error = None;
    }

    pub fn set_connection_form_auth(&mut self, auth: &str) {
        self.connection_form_auth = match auth.trim().to_ascii_lowercase().as_str() {
            "password" | "login" => "password".to_owned(),
            "oauth" => "oauth".to_owned(),
            _ => "token".to_owned(),
        };
        self.connection_form_error = None;
    }

    pub fn save_connection_form(&mut self) {
        let label = self.connection_form_label.text.trim().to_owned();
        if label.is_empty() {
            self.connection_form_error = Some("Enter a connection label.".to_owned());
            return;
        }
        let kind = if self.connection_form_kind == "local" {
            "local"
        } else {
            "remote"
        }
        .to_owned();
        let url = self.connection_form_url.text.trim().to_owned();
        let auth_mode = if kind == "local" {
            String::new()
        } else {
            match self.connection_form_auth.as_str() {
                "password" => "password",
                "oauth" => "oauth",
                _ => "token",
            }
            .to_owned()
        };
        if kind == "remote" {
            if url.is_empty() {
                self.connection_form_error = Some("Enter the gateway URL.".to_owned());
                return;
            }
            if let Err(error) = hermes_protocol::http_base(&url) {
                self.connection_form_error = Some(format!("Invalid gateway URL: {error}"));
                return;
            }
        }
        let editing_id = self.connection_editing_id.clone();
        let existing_secrets = editing_id
            .as_ref()
            .and_then(|id| self.connection_secrets.get(id))
            .cloned();
        let mut secrets = ConnectionSecrets {
            token: existing_secrets
                .as_ref()
                .and_then(|secrets| secrets.token.clone()),
            headers: existing_secrets
                .as_ref()
                .map(|secrets| secrets.headers.clone())
                .unwrap_or_default(),
        };
        let raw_token = self.connection_form_token.text.trim().to_owned();
        if !raw_token.is_empty() {
            secrets.token = Some(raw_token);
        }
        if kind == "remote" && auth_mode == "token" && secrets.token.is_none() {
            self.connection_form_error =
                Some("Enter a session token for token authentication.".to_owned());
            return;
        }
        let raw_headers = self.connection_form_headers.text.trim().to_owned();
        if !raw_headers.is_empty() {
            let mut pairs = Vec::new();
            for (index, raw_line) in raw_headers.lines().enumerate() {
                let line = raw_line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let Some((name, value)) = line.split_once(':') else {
                    self.connection_form_error = Some(format!(
                        "Expected `Name: value` on header line {}.",
                        index + 1
                    ));
                    return;
                };
                pairs.push((name.trim().to_owned(), value.trim().to_owned()));
            }
            match normalize_remote_headers(pairs) {
                Ok(headers) => secrets.headers = headers,
                Err(error) => {
                    self.connection_form_error = Some(format!("Invalid headers: {error}"));
                    return;
                }
            }
        }
        let default_profile = {
            let profile = self.connection_form_profile.text.trim().to_owned();
            if profile.is_empty() {
                None
            } else {
                Some(profile)
            }
        };
        let id = editing_id.unwrap_or_else(|| {
            let base = saved_connection_slug(&label);
            let mut candidate = base.clone();
            let mut suffix = 2;
            while self
                .saved_connections
                .iter()
                .any(|saved| saved.id == candidate)
            {
                candidate = format!("{base}-{suffix}");
                suffix += 1;
            }
            candidate
        });
        let saved = crate::preferences::SavedConnection {
            id: id.clone(),
            label,
            kind: kind.clone(),
            url: (kind == "remote" && !url.is_empty()).then_some(url),
            auth_mode,
            default_profile,
        };
        if let Some(existing) = self
            .saved_connections
            .iter_mut()
            .find(|existing| existing.id == id)
        {
            *existing = saved;
        } else {
            self.saved_connections.push(saved);
        }
        if kind == "remote" && (secrets.token.is_some() || !secrets.headers.is_empty()) {
            self.connection_secrets.insert(id, secrets);
        } else {
            self.connection_secrets.remove(&id);
        }
        self.connection_form_token = TextEdit::new("").secure();
        self.connection_form_headers = TextEdit::new("").secure();
        self.connection_form_error = None;
        self.connection_dialog_open = false;
        self.connection_editing_id = None;
        self.connection_error = None;
        self.connection_status = Some(format!(
            "Saved connection `{}`.",
            self.connection_form_label.text.trim()
        ));
        self.persist_preferences();
    }

    pub fn delete_saved_connection(&mut self, id: &str) {
        let before = self.saved_connections.len();
        self.saved_connections.retain(|saved| saved.id != id);
        if self.saved_connections.len() == before {
            return;
        }
        self.connection_secrets.remove(id);
        if self.active_connection_id.as_deref() == Some(id) {
            self.active_connection_id = None;
        }
        if self.connection_editing_id.as_deref() == Some(id) {
            self.cancel_connection_dialog();
        }
        self.connection_error = None;
        self.connection_status = Some("Saved connection removed (secrets discarded).".to_owned());
        self.persist_preferences();
    }

    pub fn switch_saved_connection(&mut self, id: &str) {
        let Some(saved) = self
            .saved_connections
            .iter()
            .find(|saved| saved.id == id)
            .cloned()
        else {
            self.connection_error = Some("That saved connection no longer exists.".to_owned());
            return;
        };
        if saved.kind == "remote" && saved.url.as_deref().is_none_or(|url| url.trim().is_empty()) {
            self.connection_error = Some("Saved connection has no gateway URL.".to_owned());
            return;
        }
        self.endpoint = self.endpoint_for_saved_connection(&saved);
        self.active_connection_id = Some(saved.id.clone());
        self.connection_error = None;
        self.connection_status = Some(format!("Switching to connection `{}`…", saved.label));
        self.persist_preferences();
        if !self.demo && self.handle.is_some() {
            if self.selected.is_some() {
                self.pending_resume = true;
            }
            self.start_connect();
        } else {
            self.note = Some(format!("Active connection: {}", saved.label));
        }
    }

    pub fn import_gateway_connections(&mut self) {
        let Some(path) = hermes_protocol::default_registry_path() else {
            self.connection_error = Some("Could not locate gateway-connections.json.".to_owned());
            return;
        };
        self.import_gateway_connections_from(&path);
    }

    pub(crate) fn import_gateway_connections_from(&mut self, path: &std::path::Path) {
        match hermes_protocol::load_registry_connections(path) {
            Ok(import) => {
                let imported = import.connections.len();
                for connection in import.connections {
                    let saved = crate::preferences::SavedConnection {
                        id: connection.id.clone(),
                        label: connection.label,
                        kind: connection.kind,
                        url: connection.url,
                        auth_mode: connection.auth_mode,
                        default_profile: connection.default_profile,
                    };
                    if let Some(existing) = self
                        .saved_connections
                        .iter_mut()
                        .find(|existing| existing.id == saved.id)
                    {
                        *existing = saved;
                    } else {
                        self.saved_connections.push(saved);
                    }
                    let mut secrets = ConnectionSecrets {
                        token: connection.token,
                        headers: connection.headers,
                    };
                    if secrets.token.is_none() && secrets.headers.is_empty() {
                        // Keep any in-memory secrets from a previous import/edit.
                    } else {
                        if secrets.token.is_none() {
                            secrets.token = self
                                .connection_secrets
                                .get(&connection.id)
                                .and_then(|existing| existing.token.clone());
                        }
                        if secrets.headers.is_empty() {
                            secrets.headers = self
                                .connection_secrets
                                .get(&connection.id)
                                .map(|existing| existing.headers.clone())
                                .unwrap_or_default();
                        }
                        self.connection_secrets.insert(connection.id, secrets);
                    }
                }
                self.connection_status = Some(format!(
                    "Imported {imported} connection(s) from {}; secrets stay in memory only.",
                    path.display()
                ));
                self.connection_error = if import.warnings.is_empty() {
                    None
                } else {
                    Some(import.warnings.join(" "))
                };
                self.persist_preferences();
            }
            Err(error) => {
                self.connection_status = None;
                self.connection_error = Some(error);
            }
        }
    }

    pub fn start_connect(&mut self) {
        if self.demo {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let is_auto = std::mem::take(&mut self.auto_reconnect);
        if !is_auto {
            self.reconnect_attempt = 0;
        }
        if let Some(sign_in) = self.sign_in.as_ref()
            && let Some(cancel) = &sign_in.oauth_cancel
        {
            cancel.store(true, Ordering::Release);
        }
        self.connect_gen += 1;
        let generation = self.connect_gen;
        let connection_profile = self.profile.clone();
        self.replay_gap_refreshes = 0;
        self.session_activate_unavailable = false;
        // Invalidate all in-flight work from the previous connection.
        self.sessions_seq += 1;
        self.history_seq += 1;
        self.send_seq += 1;
        self.reset_transcript_render_window();
        let retained_endpoint = self
            .connection_key
            .clone()
            .or_else(|| {
                self.connections
                    .contains(&self.profile)
                    .then(|| self.profile.clone())
            })
            .and_then(|key| self.connections.endpoint_for(&key))
            .or_else(|| self.connections.endpoint_for(&self.profile));
        if let Some(key) = self.connection_key.take() {
            self.connections.remove(&key);
        }
        self.client = None;
        self.connection_instance = None;
        self.phase = Phase::Connecting;
        self.host = "Connecting…".to_owned();
        self.error = None;
        self.note = None;
        self.sign_in = None;
        self.busy = false;
        self.can_stop = false;
        self.loading_history = false;
        self.loading_initial_chat = false;
        self.loading_more_sessions = false;
        self.pending_approval = None;
        self.clear_clarify_prompts_keep_requests();
        self.reset_queue_state();
        self.close_completions();
        self.active_sessions.clear();
        self.current_active = None;
        self.active_session_items.clear();
        self.session_search_hits.clear();
        self.session_search_loading = false;
        self.session_search_error = None;
        self.session_search_remote_query.clear();
        self.session_search_seq = self.session_search_seq.wrapping_add(1);
        self.command_catalog = None;
        self.command_catalog_supported = None;
        self.prompt_history.clear();
        self.runtime_session = None;
        self.execution_generation = None;
        self.session_revision = None;
        self.active_model = None;
        self.model_picker_open = false;
        self.model_search.clear();
        self.reset_session_policy_state();
        self.timeline.finalize_streaming();

        let endpoint = retained_endpoint
            .or_else(|| self.connections.endpoint_for(&self.profile))
            .unwrap_or_else(|| self.endpoint.clone());
        let probe_url = match &endpoint {
            // No static token and no signed-in session: check the remote's auth gate before
            // dialling. Open gateways fall straight through to the normal WebSocket connect.
            Endpoint::Remote {
                url,
                token: None,
                headers,
            } => Some((url.clone(), headers.clone())),
            _ => None,
        };
        let fallback_remote = match &endpoint {
            Endpoint::RemoteSignIn { session } => Some(session.base_url().to_owned()),
            _ => None,
        };
        let auth_headers = match &endpoint {
            Endpoint::Remote { headers, .. } => headers.clone(),
            Endpoint::RemoteSignIn { session } => session.custom_headers(),
            Endpoint::LocalAttach { .. } => BTreeMap::new(),
        };
        let may_reset_signin = matches!(&endpoint, Endpoint::RemoteSignIn { .. });
        let connect_endpoint = endpoint.clone();
        let task = rune::task::spawn("hermes gateway connect", move || {
            let mut imported_session: Option<Arc<hermes_protocol::RemoteSession>> = None;
            let mut imported_target: Option<hermes_protocol::GatewayTarget> = None;
            if let Some((url, headers)) = probe_url {
                match probe_remote_auth_with_headers(
                    &url,
                    headers.iter().map(|(k, v)| (k.clone(), v.clone())),
                ) {
                    Ok(info) if info.auth_required => {
                        // Reuse an existing Hermes Desktop sign-in for this host when its cookie
                        // database has a readable Hermes session. If those cookies are stale (for
                        // example after a gateway restart), fall through to the sign-in card.
                        if let Some(session) = import_hermes_session_with_headers(
                            &url,
                            headers.iter().map(|(k, v)| (k.clone(), v.clone())),
                        ) {
                            let session = Arc::new(session);
                            if let Ok(target) = session.gateway_target() {
                                imported_session = Some(session);
                                imported_target = Some(target);
                            }
                        }
                        if imported_target.is_none() {
                            if let Some(provider) =
                                info.password_provider().or_else(|| info.oauth_provider())
                            {
                                let provider_name = provider.name.clone();
                                let providers = info.providers.clone();
                                let host = info.display_host.clone();
                                let auth_flows = info.auth_flows.clone();
                                let oauth_only = info.password_provider().is_none();
                                let sign_in_headers = auth_headers.clone();
                                handle.update(move |s, tx| {
                                    if s.connect_gen != generation {
                                        return;
                                    }
                                    s.phase = Phase::SignInRequired;
                                    s.host = host.clone();
                                    s.error = None;
                                    s.note = None;
                                    s.auto_reconnect = false;
                                    s.reconnect_attempt = 0;
                                    let mut sign_in = SignInState::new(
                                        url,
                                        host,
                                        providers,
                                        provider_name,
                                        auth_flows,
                                    );
                                    sign_in.headers = sign_in_headers;
                                    sign_in.cloud_region = s.cloud_region.clone();
                                    s.sign_in = Some(sign_in);
                                    // Keep a clear error for truly unsupported browser-only gateways.
                                    if oauth_only && s.sign_in.as_ref().is_some_and(|f| !f.supports_native_oauth()) {
                                        s.error = Some(
                                            "This gateway requires browser sign-in, but it does not advertise native app sign-in.".to_owned(),
                                        );
                                    }
                                    tx.instant();
                                });
                            } else {
                                let message = format!(
                                    "{} requires browser sign-in ({}) rather than a stored session token. This spike supports username/password sign-in and reusing an existing Hermes Desktop sign-in; sign in with Hermes Desktop for this provider or configure a session token.",
                                    info.display_host,
                                    info.provider_names()
                                );
                                handle.update(move |s, tx| {
                                    if s.connect_gen != generation {
                                        return;
                                    }
                                    s.phase = Phase::Disconnected;
                                    s.host = info.display_host.clone();
                                    s.error = Some(message);
                                    s.note = None;
                                    s.auto_reconnect = false;
                                    s.reconnect_attempt = 0;
                                    s.client = None;
                                    tx.instant();
                                });
                            }
                            return;
                        }
                    }
                    Ok(_open_gateway) => {}
                    Err(error) => {
                        let message = friendly_error(&error);
                        handle.update(move |s, tx| {
                            if s.connect_gen != generation {
                                return;
                            }
                            s.fail_connect_attempt(is_auto, message);
                            tx.instant();
                        });
                        return;
                    }
                }
            }

            let mut target_local_http = None;
            let connected = if let Some(target) = imported_target.take() {
                target_local_http = target.local_http.clone();
                GatewayClient::connect(target, ClientIdentity::default())
            } else {
                match resolve_target(&endpoint) {
                    Ok(target) => {
                        target_local_http = target.local_http.clone();
                        GatewayClient::connect(target, ClientIdentity::default())
                    }
                    Err(error) => Err(error),
                }
            };
            let connection = match connected {
                Ok(connection) => connection,
                Err(error) => {
                    let reset_signin = may_reset_signin && matches!(error, ProtocolError::Auth(_));
                    let message = friendly_error(&error);
                    let reauth = if reset_signin {
                        fallback_remote.as_deref().and_then(|url| {
                            probe_remote_auth_with_headers(
                                url,
                                auth_headers.iter().map(|(k, v)| (k.clone(), v.clone())),
                            )
                            .ok()
                            .map(|info| (url.to_owned(), info))
                        })
                    } else {
                        None
                    };
                    let fallback_url = fallback_remote.clone();
                    let fallback_headers = auth_headers.clone();
                    handle.update(move |s, tx| {
                        if s.connect_gen != generation {
                            return;
                        }
                        if reset_signin {
                            if let Some((url, info)) = reauth {
                                s.enter_reauth_required(url, info, message.clone());
                            } else {
                                if let Some(url) = fallback_url {
                                    s.endpoint = Endpoint::Remote {
                                        url,
                                        token: None,
                                        headers: fallback_headers,
                                    };
                                }
                                s.client = None;
                                s.host = "Not connected".to_owned();
                                s.phase = Phase::Disconnected;
                                s.error = Some(format!(
                                    "{message} The remote sign-in is no longer valid; press Retry to sign in again."
                                ));
                                s.note = None;
                                s.busy = false;
                                s.can_stop = false;
                                s.loading_history = false;
                                s.loading_more_sessions = false;
                                s.auto_reconnect = false;
                                s.reconnect_attempt = 0;
                                s.reset_queue_state();
                                s.timeline.finalize_streaming();
                            }
                        } else {
                            s.fail_connect_attempt(is_auto, message);
                        }
                        tx.instant();
                    });
                    return;
                }
            };
            let client = connection.client.clone();
            let host = connection.target.display_host.clone();
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                let route_endpoint = if let Some(session) = imported_session {
                    // Reconnects now use the imported cookie session (fresh tickets until the
                    // gateway invalidates it; there is no password to renew it with).
                    Endpoint::RemoteSignIn { session }
                } else {
                    connect_endpoint
                };
                // State is the single reconnect owner for the active profile: register its entry
                // with registry supervision disabled so no hidden supervisor dial competes with
                // the State backoff/retry loop (background entries keep registry supervision).
                if let Err(error) = s.connections.register_with_policy(
                    connection_profile.clone(),
                    connection_profile.clone(),
                    connection,
                    SupervisionPolicy {
                        auto_reconnect: false,
                        ..SupervisionPolicy::default()
                    },
                ) {
                    s.fail_connect_attempt(is_auto, friendly_error(&error));
                    tx.instant();
                    return;
                }
                let connection_key = if s.profile != connection_profile
                    && s.connections
                        .rekey(&connection_profile, &s.profile, &s.profile)
                {
                    s.profile.clone()
                } else {
                    connection_profile
                };
                s.connection_key = Some(connection_key.clone());
                s.connection_instance = s
                    .connections
                    .info(&connection_key)
                    .map(|info| info.instance);
                s.client = Some(client);
                s.connections
                    .set_route(&connection_key, route_endpoint, target_local_http);
                s.phase = Phase::Ready;
                s.host = host;
                s.error = None;
                s.note = None;
                s.sign_in = None;
                s.auto_reconnect = false;
                s.reconnect_attempt = 0;
                s.runtime_session = None;
                s.execution_generation = None;
                s.session_revision = None;
                s.active_model = None;
                s.model_picker_open = false;
                s.model_search.clear();
                s.reset_session_policy_state();
                s.busy = false;
                s.can_stop = false;
                s.loading_history = false;
                s.loading_initial_chat = s.selected.is_none() && !s.auto_selected;
                s.loading_more_sessions = false;
                s.pending_approval = None;
                s.clear_clarify_prompts_keep_requests();
                s.timeline.finalize_streaming();
                let should_resume = s.pending_resume && s.selected.is_some();
                s.pending_resume = false;
                if let Some(client) = &s.client {
                    client.set_profile(Some(&s.profile));
                }
                s.fetch_profiles();
                s.fetch_model_defaults(false);
                s.refresh_sessions();
                s.fetch_active_sessions();
                s.fetch_command_catalog();
                s.fetch_prompt_history();
                if should_resume {
                    s.resume_active_session();
                }
                tx.instant();
            });
        });
        if let Err(error) = task {
            self.fail_connect_attempt(is_auto, format!("Could not start connection task: {error}"));
        }
    }

    /// An authenticated remote session was rejected (expired/rotated credentials). Keep the
    /// selected conversation and its transcript, show the sign-in card in re-auth mode, and mark
    /// the session for a fresh reattach after the user signs in again.
    fn enter_reauth_required(&mut self, url: String, info: RemoteAuthInfo, message: String) {
        self.reset_queue_state();
        let Some(provider) = info
            .password_provider()
            .or_else(|| info.oauth_provider())
            .cloned()
        else {
            self.client = None;
            self.host = "Not connected".to_owned();
            self.phase = Phase::Disconnected;
            self.error = Some(format!(
                "{message} The remote sign-in is no longer valid; press Retry to sign in again."
            ));
            self.note = None;
            self.busy = false;
            self.can_stop = false;
            self.loading_history = false;
            self.loading_more_sessions = false;
            self.auto_reconnect = false;
            self.reconnect_attempt = 0;
            self.timeline.finalize_streaming();
            return;
        };
        self.client = None;
        self.host = info.display_host.clone();
        self.phase = Phase::SignInRequired;
        self.error = None;
        self.note = None;
        self.auto_reconnect = false;
        self.reconnect_attempt = 0;
        self.busy = false;
        self.can_stop = false;
        self.loading_history = false;
        self.loading_more_sessions = false;
        self.timeline.finalize_streaming();
        self.pending_resume = self.selected.is_some();
        let mut sign_in = SignInState::new(
            url,
            info.display_host,
            info.providers,
            provider.name,
            info.auth_flows,
        );
        sign_in.reauth = true;
        sign_in.reauth_message = Some(message);
        sign_in.headers = self.endpoint_headers();
        sign_in.cloud_region = self.cloud_region.clone();
        self.sign_in = Some(sign_in);
    }

    /// A failed initial or automatic connect attempt. Automatic reconnect attempts are retried
    /// with capped backoff for about a minute (gateways can take a while to restart); a first
    /// manual attempt surfaces the error immediately.
    fn fail_connect_attempt(&mut self, is_auto: bool, message: String) {
        const MAX_RECONNECT_ATTEMPTS: u32 = 10;
        self.client = None;
        self.busy = false;
        self.can_stop = false;
        self.loading_history = false;
        self.loading_initial_chat = false;
        self.loading_more_sessions = false;
        self.pending_approval = None;
        self.clear_clarify_prompts_keep_requests();
        self.reset_queue_state();
        self.buffering_events = false;
        self.buffered_events.clear();
        self.replay_gap_pending = false;
        self.applying_replay = false;
        self.transcript_refresh_seq = self.transcript_refresh_seq.wrapping_add(1);
        self.own_prompt_pending = false;
        self.external_turn = false;
        self.external_turn_insert_at = None;
        self.timeline.finalize_streaming();
        if is_auto
            && self.reconnect_attempt < MAX_RECONNECT_ATTEMPTS
            && self.handle.is_some()
            && !self.demo
        {
            self.reconnect_attempt += 1;
            let attempt = self.reconnect_attempt;
            let delay = reconnect_backoff(attempt, self.reconnect_jitter_seed);
            let delay_ms = delay.as_millis() as u64;
            let wait = if delay_ms < 1_000 {
                format!("{delay_ms} ms")
            } else {
                format!("{:.2} s", delay.as_secs_f64())
            };
            self.phase = Phase::Connecting;
            self.error = None;
            self.note = Some(format!(
                "{message} Retrying in {wait} ({attempt}/{MAX_RECONNECT_ATTEMPTS})…"
            ));
            let generation = self.connect_gen;
            if let Some(handle) = self.handle.clone() {
                let _ = rune::task::spawn_after("hermes auto reconnect", delay, move || {
                    handle.update(move |s, tx| {
                        if s.connect_gen == generation
                            && s.phase == Phase::Connecting
                            && s.reconnect_attempt == attempt
                        {
                            s.auto_reconnect = true;
                            s.start_connect();
                        }
                        tx.instant();
                    });
                });
            }
        } else {
            self.phase = Phase::Disconnected;
            self.host = "Not connected".to_owned();
            self.note = None;
            self.auto_reconnect = false;
            self.reconnect_attempt = 0;
            self.error = Some(if is_auto {
                format!("{message} Automatic reconnect failed. Press Retry.")
            } else {
                message
            });
        }
    }

    // ── Model / provider picker ─────────────────────────────────────────────────────────────

    /// Provider/model shown on the composer pill for the current context.
    pub fn displayed_model(&self) -> Option<ModelChoice> {
        if self.selected.is_none() && self.runtime_session.is_none() {
            return self
                .pending_model
                .clone()
                .or_else(|| self.preferred_model.clone())
                .or_else(|| self.default_model.clone());
        }
        if let Some(active) = &self.active_model {
            return Some(active.clone());
        }
        if let Some(row) = self
            .selected
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|row| row.id == id))
            && !row.model.trim().is_empty()
        {
            return Some(ModelChoice {
                provider: String::new(),
                provider_label: String::new(),
                model: row.model.trim().to_owned(),
            });
        }
        None
    }

    pub fn open_model_picker(&mut self) {
        if self.busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        self.model_picker_open = true;
        self.model_options_open = false;
        self.model_search.clear();
        if !self.demo && self.model_providers.is_empty() {
            self.fetch_model_defaults(false);
        }
        if !self.demo {
            self.fetch_session_model();
        }
    }

    fn record_recent_model(&mut self, choice: &ModelChoice) {
        self.recent_models.retain(|existing| {
            !(existing.provider == choice.provider && existing.model == choice.model)
        });
        self.recent_models.insert(0, choice.clone());
        self.recent_models.truncate(5);
    }

    pub fn close_model_picker(&mut self) {
        self.model_picker_open = false;
        self.model_options_open = false;
        self.model_search.clear();
    }

    /// Capabilities for one provider/model pair from the last `model.options` response.
    pub fn model_capabilities(&self, provider: &str, model: &str) -> Option<&ModelCapabilities> {
        self.model_providers
            .iter()
            .find(|row| row.slug == provider)
            .and_then(|row| row.capabilities_for(model))
    }

    pub fn displayed_model_capabilities(&self) -> Option<&ModelCapabilities> {
        let choice = self.displayed_model()?;
        self.model_capabilities(&choice.provider, &choice.model)
    }

    pub fn displayed_model_has_options(&self) -> bool {
        self.displayed_model_capabilities()
            .is_some_and(|caps| caps.reasoning || caps.fast)
    }

    /// Toggle the secondary options combo for the currently chosen model.
    pub fn toggle_model_options(&mut self) {
        if self.busy
            || self.model_option_busy
            || (self.phase != Phase::Ready && !self.demo)
            || !self.displayed_model_has_options()
        {
            return;
        }
        self.model_options_open = !self.model_options_open;
        if self.model_options_open {
            self.model_picker_open = false;
            self.model_search.clear();
        }
    }

    pub fn close_model_options(&mut self) {
        self.model_options_open = false;
    }

    pub fn open_image_viewer(&mut self, source: impl Into<String>, matched: impl Into<String>) {
        self.diagram_viewer = None;
        self.image_viewer = Some(ImageViewer {
            source: source.into(),
            matched: matched.into(),
        });
        self.model_picker_open = false;
        self.model_options_open = false;
        self.profile_picker_open = false;
        self.session_menu_open = false;
    }

    pub fn close_image_viewer(&mut self) {
        self.image_viewer = None;
    }

    pub fn open_diagram_viewer(&mut self, source: impl Into<String>, matched: impl Into<String>) {
        self.image_viewer = None;
        self.diagram_viewer = Some(DiagramViewer {
            source: source.into(),
            matched: matched.into(),
        });
        self.model_picker_open = false;
        self.model_options_open = false;
        self.profile_picker_open = false;
        self.session_menu_open = false;
    }

    pub fn close_diagram_viewer(&mut self) {
        self.diagram_viewer = None;
    }

    fn apply_local_policy(&mut self, effort: Option<&str>, fast: Option<bool>) {
        if let Some(effort) = effort {
            self.reasoning_effort = normalize_effort(effort);
            self.reasoning_effort_wire.clear();
        }
        if let Some(fast) = fast {
            self.fast_mode = fast;
            self.service_tier = if fast { "priority" } else { "normal" }.to_owned();
        }
    }

    pub fn set_model_effort(&mut self, effort: &str) {
        let level = normalize_effort(effort);
        if !REASONING_EFFORTS.contains(&level.as_str()) {
            return;
        }
        self.apply_model_option_patch(Some(level), None);
    }

    pub fn toggle_model_thinking(&mut self) {
        let Some(caps) = self.displayed_model_capabilities().cloned() else {
            return;
        };
        if !caps.reasoning || caps.can_disable_reasoning == Some(false) {
            return;
        }
        let current = resolved_effort(&self.reasoning_effort);
        let next = if current == "none" { "medium" } else { "none" };
        self.apply_model_option_patch(Some(next.to_owned()), None);
    }

    pub fn toggle_model_fast(&mut self) {
        let Some(caps) = self.displayed_model_capabilities().cloned() else {
            return;
        };
        if !caps.fast && !self.fast_mode {
            return;
        }
        self.apply_model_option_patch(None, Some(!self.fast_mode));
    }

    fn apply_model_option_patch(&mut self, effort: Option<String>, fast: Option<bool>) {
        if self.busy || self.model_option_busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        let Some(choice) = self.displayed_model() else {
            return;
        };
        let Some(caps) = self
            .model_capabilities(&choice.provider, &choice.model)
            .cloned()
        else {
            return;
        };
        if effort.is_some() && !caps.reasoning {
            return;
        }
        if fast.is_some() && !caps.fast && !self.fast_mode {
            return;
        }
        if self.demo || self.selected.is_none() && self.runtime_session.is_none() {
            self.apply_local_policy(effort.as_deref(), fast);
            self.persist_preferences();
            return;
        }

        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.model_option_busy = true;
        self.model_option_seq += 1;
        let seq = self.model_option_seq;
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        let selected = self.selected.clone();
        let runtime = self.runtime_session.clone();
        let revision = self.session_revision;
        let execution_generation = self.execution_generation;
        let requested_effort = effort.clone();
        let requested_fast = fast;
        let _ = rune::task::spawn("hermes model options update", move || {
            let outcome = (|| -> Result<ModelOptionOutcome, ProtocolError> {
                let fence = ensure_live_session_blocking(
                    &client,
                    selected,
                    runtime,
                    revision,
                    execution_generation,
                )?;
                let applied = apply_options_blocking(
                    &client,
                    &fence.runtime_id,
                    fence.revision,
                    fence.execution_generation,
                    requested_effort.as_deref(),
                    requested_fast,
                )?;
                Ok(ModelOptionOutcome { fence, applied })
            })();
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.model_option_seq != seq
                    || s.history_seq != view_seq
                {
                    return;
                }
                s.model_option_busy = false;
                match outcome {
                    Ok(outcome) => {
                        s.runtime_session = Some(outcome.fence.runtime_id);
                        if let Some(stored) = outcome.fence.stored_session_id
                            && s.selected.is_none()
                        {
                            s.selected = Some(stored);
                        }
                        s.session_revision = Some(outcome.applied.revision);
                        s.note_generation(Some(outcome.applied.generation));
                        if let Some(info) = outcome.fence.info {
                            s.apply_session_info(&info);
                        }
                        if let Some(effort) = outcome.applied.effort.clone() {
                            s.reasoning_effort = normalize_effort(&effort);
                            s.reasoning_effort_wire.clear();
                        }
                        if let Some(fast) = outcome.applied.fast {
                            s.fast_mode = fast;
                            s.service_tier =
                                outcome.applied.service_tier.clone().unwrap_or_else(|| {
                                    if fast { "priority" } else { "normal" }.to_owned()
                                });
                        }
                        if outcome.applied.deferred {
                            s.note = Some(
                                "Model option recorded; it applies when the current turn ends."
                                    .to_owned(),
                            );
                        }
                        s.persist_preferences();
                        s.error = None;
                    }
                    Err(error) => {
                        s.error = Some(format!(
                            "Could not update model options: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Apply the model/provider/policy fields carried in a session snapshot or event.
    pub fn apply_session_info(&mut self, info: &SessionInfoLite) {
        let provider = info.provider.as_deref().map(str::trim).unwrap_or("");
        let model = info.model.as_deref().map(str::trim).unwrap_or("");
        if !provider.is_empty() && !model.is_empty() {
            let provider_label = provider_label_for(&self.model_providers, provider);
            let choice = ModelChoice {
                provider: provider.to_owned(),
                provider_label,
                model: model.to_owned(),
            };
            self.record_recent_model(&choice);
            self.active_model = Some(choice);
        }
        if let Some(effort) = info.reasoning_effort.as_deref() {
            self.reasoning_effort = normalize_effort(effort);
        }
        if let Some(wire) = info.reasoning_effort_wire.as_deref() {
            self.reasoning_effort_wire = wire.trim().to_owned();
        }
        if let Some(fast) = info.fast {
            self.fast_mode = fast;
        }
        if let Some(tier) = info.service_tier.as_deref() {
            self.service_tier = tier.trim().to_owned();
        }
    }

    /// Fetch the provider/model catalog and the profile's default model. `refresh` asks the
    /// gateway to re-pull provider inventories instead of using its cached list.
    pub fn fetch_model_defaults(&mut self, refresh: bool) {
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.models_seq += 1;
        let seq = self.models_seq;
        let generation = self.connect_gen;
        self.model_catalog_loading = true;
        let _ = rune::task::spawn("hermes model.options", move || {
            let result = client
                .request("model.options", model_options_params(None, refresh))
                .and_then(|value| parse_value::<ModelOptionsResult>(value, "model.options"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.models_seq != seq {
                    return;
                }
                s.model_catalog_loading = false;
                if let Ok(options) = result {
                    s.model_providers = options.providers;
                    let provider = options.provider.trim();
                    let model = options.model.trim();
                    if !provider.is_empty() && !model.is_empty() {
                        let provider_label = provider_label_for(&s.model_providers, provider);
                        let choice = ModelChoice {
                            provider: provider.to_owned(),
                            provider_label,
                            model: model.to_owned(),
                        };
                        s.default_model = Some(choice.clone());
                        if s.recent_models.is_empty() {
                            s.recent_models.push(choice);
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    /// Ask the gateway to refresh provider inventories and refresh the current session's model.
    pub fn refresh_model_catalog(&mut self) {
        if self.demo || self.phase != Phase::Ready || self.busy {
            return;
        }
        self.fetch_model_defaults(true);
        self.fetch_session_model();
    }

    /// Refresh the model/provider of the selected conversation from `model.options` with that
    /// session as context. Falls back to the global catalog lookup when a stored draft id is not a
    /// live session.
    pub fn fetch_session_model(&mut self) {
        if self.demo {
            return;
        }
        let Some(context) = self
            .runtime_session
            .clone()
            .or_else(|| self.selected.clone())
        else {
            self.active_model = None;
            return;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.active_model_seq += 1;
        let seq = self.active_model_seq;
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes model.options session", move || {
            let scoped = client
                .request("model.options", model_options_params(Some(&context), false))
                .and_then(|value| parse_value::<ModelOptionsResult>(value, "model.options"))
                .map(|options| (options, true));
            let result = match scoped {
                Ok(ok) => Ok(ok),
                Err(_) => client
                    .request("model.options", model_options_params(None, false))
                    .and_then(|value| parse_value::<ModelOptionsResult>(value, "model.options"))
                    .map(|options| (options, false)),
            };
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.active_model_seq != seq {
                    return;
                }
                let still_current = s.runtime_session.as_deref() == Some(context.as_str())
                    || s.selected.as_deref() == Some(context.as_str());
                if !still_current {
                    return;
                }
                if let Ok((options, scoped)) = result {
                    if s.model_providers.is_empty() && !options.providers.is_empty() {
                        s.model_providers = options.providers;
                    }
                    if scoped {
                        let provider = options.provider.trim();
                        let model = options.model.trim();
                        if !provider.is_empty() && !model.is_empty() {
                            let provider_label = provider_label_for(&s.model_providers, provider);
                            let choice = ModelChoice {
                                provider: provider.to_owned(),
                                provider_label,
                                model: model.to_owned(),
                            };
                            s.record_recent_model(&choice);
                            s.active_model = Some(choice);
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    /// Apply the picked provider/model. New chats keep it as a pending creation option; an
    /// existing conversation is resumed (if it was only being viewed from history) and switched
    /// through the canonical, revision/generation-fenced `session.mutate{operation:"model"}`.
    pub fn choose_model(&mut self, provider: String, model: String) {
        if self.busy || self.model_option_busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        let provider = provider.trim().to_owned();
        let model = model.trim().to_owned();
        if provider.is_empty() || model.is_empty() {
            return;
        }
        let provider_label = provider_label_for(&self.model_providers, &provider);
        let choice = ModelChoice {
            provider,
            provider_label,
            model,
        };
        self.model_picker_open = false;
        self.model_options_open = false;
        self.model_search.clear();
        self.pending_model_confirmation = None;
        self.error = None;
        // Any in-flight session-model refresh must not overwrite the pick we are applying now.
        self.active_model_seq += 1;

        if self.selected.is_none() && self.runtime_session.is_none() {
            self.pending_model = Some(choice.clone());
            self.preferred_model = Some(choice.clone());
            self.record_recent_model(&choice);
            self.persist_preferences();
            return;
        }
        if self.demo {
            self.active_model = Some(choice.clone());
            self.preferred_model = Some(choice.clone());
            self.record_recent_model(&choice);
            if let Some(row) = self
                .selected
                .as_deref()
                .and_then(|id| self.sessions.iter_mut().find(|row| row.id == id))
            {
                row.model = choice.model;
            }
            self.persist_preferences();
            return;
        }

        self.start_model_switch(choice, None);
    }

    pub fn cancel_model_confirmation(&mut self) {
        self.pending_model_confirmation = None;
        self.note = None;
    }

    pub fn confirm_model_switch(&mut self) {
        let Some(pending) = self.pending_model_confirmation.take() else {
            return;
        };
        if self.busy {
            self.pending_model_confirmation = Some(pending);
            return;
        }
        let choice = ModelChoice {
            provider: pending.provider,
            provider_label: pending.provider_label,
            model: pending.model,
        };
        self.start_model_switch(choice, Some(pending.token));
    }

    fn start_model_switch(&mut self, choice: ModelChoice, confirm: Option<String>) {
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.pending_model_confirmation = None;
        self.error = None;
        self.busy = true;
        self.can_stop = false;
        self.note = Some("Switching model…".to_owned());
        self.model_switch_seq += 1;
        let seq = self.model_switch_seq;
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        let selected = self.selected.clone();
        let runtime = self.runtime_session.clone();
        let revision = self.session_revision;
        let execution_generation = self.execution_generation;
        let chosen = choice.clone();
        let _ = rune::task::spawn("hermes session model switch", move || {
            let outcome = switch_model_blocking(
                &client,
                selected,
                runtime,
                revision,
                execution_generation,
                &chosen,
                confirm.as_deref(),
            );
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.model_switch_seq != seq
                    || s.history_seq != view_seq
                {
                    return;
                }
                s.busy = false;
                s.note = None;
                match outcome {
                    Ok(outcome) => {
                        s.runtime_session = Some(outcome.runtime_id.clone());
                        if let Some(key) = s.current_active.clone()
                            && let Some(entry) = s.active_sessions.get_mut(&key)
                        {
                            entry.runtime_id = outcome.runtime_id.clone();
                        }
                        if let Some(stored) = outcome.stored_session_id
                            && s.selected.is_none()
                        {
                            s.selected = Some(stored);
                        }
                        s.session_revision = Some(outcome.revision);
                        s.note_generation(Some(outcome.execution_generation));
                        s.request_session_info(&outcome.runtime_id);
                        if let Some(info) = outcome.info {
                            s.apply_session_info(&info);
                        }
                        s.active_model = Some(choice.clone());
                        s.preferred_model = Some(choice.clone());
                        s.record_recent_model(&choice);
                        if let Some(row) = s
                            .selected
                            .as_deref()
                            .and_then(|id| s.sessions.iter_mut().find(|row| row.id == id))
                        {
                            row.model = choice.model.clone();
                        }
                        if outcome.deferred {
                            s.note = Some(
                                "Model change recorded; it applies when the current turn ends."
                                    .to_owned(),
                            );
                        }
                        s.pending_model_confirmation = None;
                        s.persist_preferences();
                        s.error = None;
                    }
                    Err(ProtocolError::ConfirmationRequired { message, token }) => {
                        s.pending_model_confirmation = Some(ModelConfirmation {
                            provider: choice.provider.clone(),
                            provider_label: choice.provider_label.clone(),
                            model: choice.model.clone(),
                            message,
                            token,
                        });
                        s.note = Some("Confirm the model switch to continue.".to_owned());
                        s.error = None;
                    }
                    Err(error) => {
                        s.pending_model_confirmation = None;
                        s.error = Some(format!(
                            "Could not switch model: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Exchange the username/password entered on the sign-in card for a remote gateway session,
    /// validate that the session can mint a socket ticket, then connect. The password is moved
    /// into this one background call and is not kept on the resulting `RemoteSession`.
    pub fn begin_sign_in(&mut self) {
        let Some(sign_in) = self.sign_in.as_ref() else {
            return;
        };
        if sign_in.submitting {
            return;
        }
        if sign_in.username.text.trim().is_empty() || sign_in.password.text.is_empty() {
            if let Some(sign_in) = self.sign_in.as_mut() {
                sign_in.error = Some("Enter both username and password.".to_owned());
            }
            return;
        }
        let Some(handle) = self.handle.clone() else {
            if let Some(sign_in) = self.sign_in.as_mut() {
                sign_in.error =
                    Some("Sign-in needs the running app; this is a static preview.".to_owned());
            }
            return;
        };
        let url = sign_in.url.clone();
        let provider = sign_in.provider.clone();
        let reauth = sign_in.reauth;
        let username = sign_in.username.text.trim().to_owned();
        let password = sign_in.password.text.clone();
        let headers = sign_in.headers.clone();
        if let Some(sign_in) = self.sign_in.as_mut() {
            sign_in.submitting = true;
            sign_in.error = None;
            sign_in.oauth_url = None;
            sign_in.oauth_cancel = None;
        }
        self.error = None;
        self.note = Some("Signing in…".to_owned());
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes remote sign in", move || {
            let outcome = sign_in_remote_with_provider_with_headers(
                &url,
                &provider,
                &username,
                &password,
                headers.iter().map(|(k, v)| (k.clone(), v.clone())),
            )
            .and_then(|session| {
                let session = Arc::new(session);
                // Mint once now so an accepted password with an unusable ticket/session is
                // reported on the sign-in card instead of as a generic connect failure.
                let _ = session.gateway_target()?;
                Ok(session)
            });
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                match outcome {
                    Ok(session) => {
                        if reauth {
                            s.pending_resume = s.selected.is_some();
                        }
                        s.connections
                            .retain_endpoint(&s.profile, Endpoint::RemoteSignIn { session });
                        s.sign_in = None;
                        s.note = None;
                        s.error = None;
                        s.start_connect();
                    }
                    Err(error) => {
                        s.note = None;
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.error = Some(friendly_error(&error));
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    /// Start Hermes Portal/cloud RFC 8628 device-code sign-in. Shows the user code and
    /// verification link, polls in the background and installs the resulting session in memory.
    pub fn begin_device_sign_in(&mut self) {
        let Some(sign_in) = self.sign_in.as_ref() else {
            return;
        };
        if sign_in.submitting {
            return;
        }
        let Some(handle) = self.handle.clone() else {
            if let Some(sign_in) = self.sign_in.as_mut() {
                sign_in.error =
                    Some("Sign-in needs the running app; this is a static preview.".to_owned());
            }
            return;
        };
        let url = sign_in.url.clone();
        let headers = sign_in.headers.clone();
        let region_id = sign_in.cloud_region.clone();
        let provider = sign_in.provider.clone();
        let directory = match hermes_protocol::CloudRegionDirectory::from_environment(&url) {
            Ok(directory) => directory,
            Err(error) => {
                if let Some(sign_in) = self.sign_in.as_mut() {
                    sign_in.error = Some(friendly_error(&error));
                }
                return;
            }
        };
        let region = match directory.resolve(&region_id) {
            Ok(region) => region.clone(),
            Err(error) => {
                if let Some(sign_in) = self.sign_in.as_mut() {
                    sign_in.error = Some(friendly_error(&error));
                }
                return;
            }
        };
        let endpoint_url = region.base_url.clone();
        let client_id = region.client_id_for_provider(&provider);
        let mapping_region = region.clone();
        let mapping_gateway_url = url.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_worker = cancel.clone();
        if let Some(sign_in) = self.sign_in.as_mut() {
            sign_in.submitting = true;
            sign_in.error = None;
            sign_in.oauth_url = None;
            sign_in.device_login = None;
            sign_in.oauth_cancel = Some(cancel);
            sign_in.device_login = None;
        }
        self.error = None;
        self.note = Some("Requesting a device sign-in code…".to_owned());
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes device sign in", move || {
            let headers_vec: Vec<(String, String)> = headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let device = match hermes_protocol::request_device_code(
                &endpoint_url,
                &client_id,
                None,
                headers_vec.iter().cloned(),
            ) {
                Ok(device) => device,
                Err(error) => {
                    let cancel_for_ui = cancel_for_worker.clone();
                    handle.update(move |s, tx| {
                        if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                            return;
                        }
                        s.note = None;
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.oauth_cancel = None;
                            sign_in.error = Some(friendly_error(&error));
                        }
                        tx.instant();
                    });
                    return;
                }
            };
            let device_for_ui = device.clone();
            let verification_url = device
                .verification_uri_complete
                .clone()
                .unwrap_or_else(|| device.verification_uri.clone());
            let open_url = device.verification_uri.clone();
            let cancel_for_ui = cancel_for_worker.clone();
            handle.update(move |s, tx| {
                if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                    return;
                }
                let _ = open_sign_in_browser(&open_url);
                if let Some(sign_in) = s.sign_in.as_mut() {
                    sign_in.oauth_url = Some(verification_url);
                    sign_in.device_login = Some(device_for_ui);
                }
                s.note = Some("Enter the device code in your browser…".to_owned());
                tx.instant();
            });
            let tokens = hermes_protocol::wait_for_device_token(
                &endpoint_url,
                &client_id,
                &device,
                headers_vec.iter().cloned(),
                Some(&cancel_for_worker),
            );
            let outcome = tokens.and_then(|tokens| {
                let session = hermes_protocol::map_cloud_tokens_to_gateway_session(
                    &mapping_region,
                    &mapping_gateway_url,
                    tokens,
                    None,
                    headers_vec.iter().cloned(),
                )?;
                Ok(Arc::new(session))
            });
            let cancel_for_ui = cancel_for_worker.clone();
            handle.update(move |s, tx| {
                if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                    return;
                }
                match outcome {
                    Ok(session) => {
                        s.connections
                            .retain_endpoint(&s.profile, Endpoint::RemoteSignIn { session });
                        s.sign_in = None;
                        s.note = None;
                        s.error = None;
                        s.start_connect();
                    }
                    Err(error) => {
                        let cancelled = cancel_for_ui.load(Ordering::Acquire);
                        s.note = if cancelled {
                            Some("Sign-in cancelled.".to_owned())
                        } else {
                            None
                        };
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.oauth_url = None;
                            sign_in.oauth_cancel = None;
                            sign_in.device_login = None;
                            sign_in.error = if cancelled {
                                None
                            } else {
                                Some(friendly_error(&error))
                            };
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    /// Start native browser OAuth sign-in (PKCE loopback). The browser URL is shown in the card
    /// while we wait for the loopback callback; cancellation is cooperative via an AtomicBool.
    pub fn begin_oauth_sign_in(&mut self) {
        let Some(sign_in) = self.sign_in.as_ref() else {
            return;
        };
        if sign_in.submitting {
            return;
        }
        if !sign_in.supports_native_oauth() {
            if let Some(sign_in) = self.sign_in.as_mut() {
                sign_in.error =
                    Some("This gateway does not advertise native browser sign-in.".to_owned());
            }
            return;
        }
        let Some(handle) = self.handle.clone() else {
            if let Some(sign_in) = self.sign_in.as_mut() {
                sign_in.error =
                    Some("Sign-in needs the running app; this is a static preview.".to_owned());
            }
            return;
        };
        let url = sign_in.url.clone();
        let reauth = sign_in.reauth;
        let headers = sign_in.headers.clone();
        let provider = if sign_in.uses_oauth() {
            Some(sign_in.provider.clone())
        } else {
            sign_in.oauth_provider().map(|p| p.name.clone())
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_worker = cancel.clone();
        if let Some(sign_in) = self.sign_in.as_mut() {
            sign_in.submitting = true;
            sign_in.error = None;
            sign_in.oauth_url = None;
            sign_in.oauth_cancel = Some(cancel);
        }
        self.error = None;
        self.note = Some("Opening browser for sign-in…".to_owned());
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes remote oauth sign in", move || {
            let preflight_cancel = cancel_for_worker.clone();
            let prepared = start_native_login(&url, provider.as_deref()).and_then(|pending| {
                let launch = hermes_protocol::resolve_native_authorize_url_with_cancel(
                    &url,
                    &pending.authorize_url,
                    headers.iter().map(|(k, v)| (k.clone(), v.clone())),
                    Some(preflight_cancel),
                )?;
                Ok((pending, launch))
            });
            let (pending, launch) = match prepared {
                Ok(prepared) => prepared,
                Err(error) => {
                    let cancel_for_ui = cancel_for_worker.clone();
                    handle.update(move |s, tx| {
                        if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                            return;
                        }
                        s.note = None;
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.oauth_url = None;
                            sign_in.oauth_cancel = None;
                            sign_in.error = Some(friendly_error(&error));
                        }
                        tx.instant();
                    });
                    return;
                }
            };

            let authorize_url = launch.url.clone();
            let launch_for_ui = launch.clone();
            let cancel_for_ui = cancel_for_worker.clone();
            handle.update(move |s, tx| {
                if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                    return;
                }
                if let Some(sign_in) = s.sign_in.as_mut() {
                    apply_oauth_authorize_launch(sign_in, launch_for_ui);
                }
                s.note = Some("Complete sign-in in your browser…".to_owned());
                tx.instant();
            });

            let open_error = open_sign_in_browser(&authorize_url).err();
            if let Some(error) = open_error {
                let message = format!(
                    "Could not open a browser automatically ({}). Use the sign-in link below.",
                    friendly_error(&error)
                );
                let cancel_for_ui = cancel_for_worker.clone();
                handle.update(move |s, tx| {
                    if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                        return;
                    }
                    s.note = Some(message);
                    tx.instant();
                });
            }

            enum OAuthOutcome {
                Ok(Arc<hermes_protocol::RemoteSession>),
                Cancelled,
                Loopback(LoopbackError),
                Protocol(ProtocolError),
            }

            let outcome = match pending.wait_for_code(DEFAULT_LOGIN_TIMEOUT, &cancel_for_worker) {
                Ok(callback) => match callback
                    .exchange_with_headers(headers.iter().map(|(k, v)| (k.clone(), v.clone())))
                {
                    Ok(tokens) => match oauth_session_from_tokens_with_headers(
                        &url,
                        tokens,
                        headers.iter().map(|(k, v)| (k.clone(), v.clone())),
                    ) {
                        Ok(session) => {
                            let session = Arc::new(session);
                            match session.gateway_target() {
                                Ok(_) => OAuthOutcome::Ok(session),
                                Err(error) => OAuthOutcome::Protocol(error),
                            }
                        }
                        Err(error) => OAuthOutcome::Protocol(error),
                    },
                    Err(error) => OAuthOutcome::Protocol(error),
                },
                Err(LoopbackError::Cancelled(_)) => OAuthOutcome::Cancelled,
                Err(error) => OAuthOutcome::Loopback(error),
            };

            let cancel_for_ui = cancel_for_worker.clone();
            handle.update(move |s, tx| {
                if !oauth_attempt_current(s, generation, &cancel_for_ui) {
                    return;
                }
                match outcome {
                    OAuthOutcome::Ok(session) => {
                        if reauth {
                            s.pending_resume = s.selected.is_some();
                        }
                        s.connections
                            .retain_endpoint(&s.profile, Endpoint::RemoteSignIn { session });
                        s.sign_in = None;
                        s.note = None;
                        s.error = None;
                        s.start_connect();
                    }
                    OAuthOutcome::Cancelled => {
                        s.note = Some("Sign-in cancelled.".to_owned());
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.oauth_url = None;
                            sign_in.oauth_cancel = None;
                            sign_in.error = None;
                        }
                    }
                    OAuthOutcome::Loopback(error) => {
                        s.note = None;
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.oauth_url = None;
                            sign_in.oauth_cancel = None;
                            sign_in.error = Some(friendly_error(&ProtocolError::from(error)));
                        }
                    }
                    OAuthOutcome::Protocol(error) => {
                        let cancelled = cancel_for_ui.load(Ordering::Acquire);
                        s.note = if cancelled {
                            Some("Sign-in cancelled.".to_owned())
                        } else {
                            None
                        };
                        if let Some(sign_in) = s.sign_in.as_mut() {
                            sign_in.submitting = false;
                            sign_in.oauth_url = None;
                            sign_in.oauth_cancel = None;
                            sign_in.error = if cancelled {
                                None
                            } else {
                                Some(friendly_error(&error))
                            };
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn cancel_oauth_sign_in(&mut self) {
        if let Some(sign_in) = self.sign_in.as_mut() {
            if let Some(cancel) = &sign_in.oauth_cancel {
                cancel.store(true, Ordering::Release);
            }
            sign_in.oauth_cancel = None;
            sign_in.submitting = false;
            sign_in.oauth_url = None;
            sign_in.device_login = None;
            sign_in.error = None;
        }
        self.note = Some("Sign-in cancelled.".to_owned());
    }

    fn refresh_sessions(&mut self) {
        self.request_sessions(40, 0, false);
    }

    /// Whether the authoritative list reports more rows than are currently loaded.
    pub fn can_load_more(&self) -> bool {
        !self.demo
            && self.phase == Phase::Ready
            && !self.loading_more_sessions
            && (self.sessions.len() as i64) < self.sessions_total
    }

    /// Append the next page of sessions. Remote (REST) lists paginate; the local `projects.tree`
    /// fallback has no paging, so it reports no more rows.
    pub fn load_more_sessions(&mut self) {
        if !self.can_load_more() {
            return;
        }
        let offset = self.sessions.len();
        self.request_sessions(40, offset, true);
    }

    /// Toggle the sidebar between active chats and the archived-session manager.
    pub fn toggle_session_archive_view(&mut self) {
        if self.phase != Phase::Ready && !self.demo {
            return;
        }
        self.session_archive_view = !self.session_archive_view;
        self.session_menu_open = false;
        self.confirm_delete = None;
        self.confirm_restore_session = None;
        self.error = None;
        if self.session_archive_view {
            self.archived_sessions_error = None;
            if !self.demo {
                self.refresh_archived_sessions();
            }
        }
    }

    /// Whether the archive list has a next page the user can load.
    pub fn can_load_more_archived(&self) -> bool {
        !self.demo
            && self.phase == Phase::Ready
            && !self.archived_sessions_loading
            && !self.archived_sessions_loading_more
            && (self.archived_sessions.len() as i64) < self.archived_sessions_total
    }

    pub fn refresh_archived_sessions(&mut self) {
        if self.demo {
            return;
        }
        self.request_archived_sessions(40, 0, false);
    }

    pub fn load_more_archived_sessions(&mut self) {
        if !self.can_load_more_archived() {
            return;
        }
        let offset = self.archived_sessions.len();
        self.request_archived_sessions(40, offset, true);
    }

    fn request_archived_sessions(&mut self, limit: usize, offset: usize, append: bool) {
        if self.demo {
            return;
        }
        let profile = self.profile.clone();
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let route = self.route_for_profile(&profile);
        let profile_home = self
            .profiles
            .iter()
            .find(|row| row.name == profile)
            .map(|row| row.path.trim().to_owned())
            .filter(|path| !path.is_empty());
        self.archived_sessions_seq = self.archived_sessions_seq.wrapping_add(1);
        let seq = self.archived_sessions_seq;
        let generation = self.connect_gen;
        let profile_for_ui = profile.clone();
        self.archived_sessions_loading = !append;
        self.archived_sessions_loading_more = append;
        self.archived_sessions_error = None;
        let _ = rune::task::spawn("hermes archived session list", move || {
            let path = hermes_protocol::archived_session_list_path(
                limit,
                offset,
                Some(profile_for_ui.as_str()),
            );
            let result = route
                .ok_or_else(|| {
                    ProtocolError::Config("No live connection for this profile.".to_owned())
                })
                .and_then(|route| route.profile_rest(profile_home.as_deref(), "GET", &path, None))
                .and_then(|value| parse_value::<PaginatedSessions>(value, "session.list.archived"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.archived_sessions_seq != seq
                    || s.profile != profile_for_ui
                {
                    return;
                }
                s.archived_sessions_loading = false;
                s.archived_sessions_loading_more = false;
                match result {
                    Ok(page) => {
                        let mut rows: Vec<SessionRow> = page
                            .sessions
                            .into_iter()
                            .filter(SessionRow::is_archived_session)
                            .collect();
                        let total = page.total.max(rows.len() as i64);
                        if append {
                            for row in rows {
                                if !s
                                    .archived_sessions
                                    .iter()
                                    .any(|existing| existing.id == row.id)
                                {
                                    s.archived_sessions.push(row);
                                }
                            }
                            s.archived_sessions_total = total.max(s.archived_sessions.len() as i64);
                        } else {
                            s.archived_sessions = std::mem::take(&mut rows);
                            s.archived_sessions_total = total.max(s.archived_sessions.len() as i64);
                        }
                        s.archived_sessions_error = None;
                    }
                    Err(error) => {
                        s.archived_sessions_error = Some(format!(
                            "Could not list archived sessions: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Ask for confirmation before restoring an archived session to the active chat list.
    pub fn request_restore_archived(&mut self, id: &str) {
        if self.restoring_archived.is_some() {
            return;
        }
        let id = id.trim();
        if id.is_empty() || !self.archived_sessions.iter().any(|row| row.id == id) {
            self.archived_sessions_error =
                Some("That archived session is no longer available.".to_owned());
            return;
        }
        self.confirm_restore_session = Some(id.to_owned());
        self.archived_sessions_error = None;
        self.error = None;
    }

    pub fn cancel_restore_archived(&mut self) {
        self.confirm_restore_session = None;
    }

    pub fn confirm_restore_archived(&mut self) {
        let Some(id) = self.confirm_restore_session.take() else {
            return;
        };
        if self.restoring_archived.is_some() {
            return;
        }
        if !self.archived_sessions.iter().any(|row| row.id == id) {
            self.archived_sessions_error =
                Some("That archived session is no longer available.".to_owned());
            return;
        }
        if self.demo {
            self.apply_archived_restore_outcome(&id, Ok(()));
            return;
        }
        let (Some(handle), Some(route), Some(_client)) = (
            self.handle.clone(),
            self.route_for_profile(&self.profile),
            self.client_for_profile(&self.profile),
        ) else {
            self.apply_archived_restore_outcome(
                &id,
                Err(ProtocolError::Config(
                    "No live connection for this profile.".to_owned(),
                )),
            );
            return;
        };
        let profile = self.profile.clone();
        let generation = self.connect_gen;
        let profile_home = self
            .profiles
            .iter()
            .find(|row| row.name == profile)
            .map(|row| row.path.trim().to_owned())
            .filter(|path| !path.is_empty());
        self.restoring_archived = Some(id.clone());
        self.archived_sessions_error = None;
        let _ = rune::task::spawn("hermes restore archived session", move || {
            let result =
                restore_archived_session_rest(&route, &profile, profile_home.as_deref(), &id);
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                s.apply_archived_restore_outcome(&id, result);
                tx.instant();
            });
        });
    }

    fn apply_archived_restore_outcome(&mut self, id: &str, result: Result<(), ProtocolError>) {
        self.restoring_archived = None;
        match result {
            Ok(()) => {
                let restored = self
                    .archived_sessions
                    .iter()
                    .position(|row| row.id == id)
                    .map(|index| {
                        let mut row = self.archived_sessions.remove(index);
                        row.archived = false;
                        row
                    });
                self.archived_sessions_total = self.archived_sessions.len() as i64;
                if let Some(row) = restored {
                    if !self.sessions.iter().any(|existing| existing.id == row.id) {
                        self.sessions.insert(0, row);
                        self.sessions_total = self.sessions_total.max(self.sessions.len() as i64);
                    }
                    self.note = Some("Session restored to chats.".to_owned());
                    self.archived_sessions_error = None;
                    self.error = None;
                } else {
                    self.archived_sessions_error =
                        Some("That archived session is no longer available.".to_owned());
                }
            }
            Err(error) => {
                // Keep the archived row and local state untouched; surface the gateway refusal.
                self.archived_sessions_error = Some(format!(
                    "Could not restore session: {}",
                    friendly_error(&error)
                ));
            }
        }
    }

    fn request_sessions(&mut self, limit: usize, offset: usize, append: bool) {
        let profile = self.profile.clone();
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let Some(client) = self.client_for_profile(&profile) else {
            return;
        };
        let route = self.route_for_profile(&profile);
        let profile_home = self
            .profiles
            .iter()
            .find(|row| row.name == profile)
            .map(|row| row.path.trim().to_owned())
            .filter(|path| !path.is_empty());
        self.sessions_seq += 1;
        let seq = self.sessions_seq;
        let generation = self.connect_gen;
        let profile_for_ui = profile.clone();
        if append {
            self.loading_more_sessions = true;
        }
        let _ = rune::task::spawn("hermes session list", move || {
            let named_profile = profile.trim();
            let rest_profile = (!named_profile.is_empty()
                && !named_profile.eq_ignore_ascii_case("default"))
            .then_some(named_profile);
            let ws_list = || {
                client
                    .request("session.list", session_list_params(200))
                    .and_then(|value| parse_value::<SessionListResult>(value, "session.list"))
                    .map(|list| {
                        let mut rows = list.sessions;
                        rows.retain(SessionRow::is_listed_session);
                        let total = rows.len() as i64;
                        (rows, Some(total))
                    })
            };
            let local_route = route.as_ref().filter(|route| {
                route.is_local_attach()
                    && route.local_rest_allowed(rest_profile, profile_home.as_deref())
            });
            let remote_route = route.as_ref().filter(|route| !route.is_local_attach());
            let result: Result<(Vec<SessionRow>, Option<i64>), ProtocolError> =
                if let Some(route) = local_route {
                    // Same-user local REST through this profile's registered local HTTP metadata.
                    // Fall back to the profile-scoped WebSocket list or project-tree preview when
                    // the local control socket cannot issue one.
                    match route.list_sessions_for_profile(
                        profile_home.as_deref(),
                        limit,
                        offset,
                        rest_profile,
                    ) {
                        Ok(page) => Ok((page.sessions, Some(page.total))),
                        Err(error) if append => Err(error),
                        Err(error) => {
                            if rest_profile.is_some() {
                                ws_list().map_err(|_| error)
                            } else {
                                fetch_tree_sessions(&client)
                                    .map(|rows| (rows, None))
                                    .map_err(|_| error)
                            }
                        }
                    }
                } else {
                    // Signed-in and token remotes use the authoritative REST list routed through
                    // the registry entry with `profile=` for named profiles. Local attach without
                    // control-socket metadata falls back to the project tree.
                    let rest = remote_route.map(|route| {
                        route.list_sessions_for_profile(
                            profile_home.as_deref(),
                            limit,
                            offset,
                            rest_profile,
                        )
                    });
                    match rest {
                        Some(Ok(page)) => Ok((page.sessions, Some(page.total))),
                        Some(Err(error)) => {
                            if append {
                                Err(error)
                            } else if rest_profile.is_some() {
                                // Older transports may lack REST profile selection; keep the
                                // profile-scoped WebSocket list, then the project tree, as fallback.
                                ws_list().or_else(|_| {
                                    fetch_tree_sessions(&client)
                                        .map(|rows| (rows, None))
                                        .map_err(|_| error)
                                })
                            } else {
                                match fetch_tree_sessions(&client) {
                                    Ok(rows) => Ok((rows, None)),
                                    // The REST error is the more useful one when the WebSocket
                                    // fallback also fails (e.g. a remote without the older tree
                                    // shape).
                                    Err(_) => Err(error),
                                }
                            }
                        }
                        None => fetch_tree_sessions(&client).map(|rows| (rows, None)),
                    }
                };
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.sessions_seq != seq
                    || s.profile != profile_for_ui
                {
                    return;
                }
                s.loading_more_sessions = false;
                match result {
                    Ok((rows, total)) => {
                        if append {
                            for row in rows {
                                if !s.sessions.iter().any(|existing| existing.id == row.id) {
                                    s.sessions.push(row);
                                }
                            }
                            let total = total.unwrap_or(s.sessions.len() as i64);
                            s.sessions_total = total.max(s.sessions.len() as i64);
                        } else {
                            s.sessions = rows;
                            let total = total.unwrap_or(s.sessions.len() as i64);
                            s.sessions_total = total.max(s.sessions.len() as i64);
                            if !s.auto_selected {
                                s.auto_selected = true;
                                if s.selected.is_none() && !s.busy && !s.pending_resume {
                                    let next = s
                                        .sessions
                                        .iter()
                                        .find(|row| row.is_listed_session())
                                        .or_else(|| s.sessions.first())
                                        .map(|row| row.id.clone());
                                    if let Some(id) = next {
                                        s.select_session(&id);
                                    }
                                }
                            }
                        }
                        s.error = None;
                    }
                    Err(error) => {
                        s.error = Some(format!(
                            "Could not list sessions: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                if !append {
                    s.loading_initial_chat = false;
                }
                tx.instant();
            });
        });
    }

    /// Reattach the selected session after a reconnect from a full canonical snapshot: transcript,
    /// running state, execution generation and any still-open prompts. Called once per successful
    /// reconnect before events resume flowing.
    fn resume_active_session(&mut self) {
        if self.phase != Phase::Ready {
            self.pending_resume = false;
            return;
        }
        let Some(stored) = self.selected.clone() else {
            self.pending_resume = false;
            return;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.pending_resume = false;
            return;
        };
        self.pending_resume = false;
        self.loading_history = true;
        self.loading_more_sessions = false;
        self.buffering_events = true;
        self.buffered_events.clear();
        self.replay_gap_pending = false;
        self.applying_replay = false;
        self.runtime_session = None;
        self.execution_generation = None;
        self.pending_approval = None;
        self.clear_clarify_prompts_keep_requests();
        self.busy = false;
        self.can_stop = false;
        self.error = None;
        self.note = Some("Reattaching session…".to_owned());
        self.history_seq += 1;
        self.transcript_refresh_seq = self.transcript_refresh_seq.wrapping_add(1);
        self.own_prompt_pending = false;
        self.external_turn = false;
        self.external_turn_insert_at = None;
        let seq = self.history_seq;
        let generation = self.connect_gen;
        let requested = stored.clone();
        let _ = rune::task::spawn("hermes session reattach", move || {
            let result = client
                .request("session.resume", reattach_session_params(&requested))
                .and_then(|value| parse_value::<SessionResumeResult>(value, "session.resume"));
            if let Ok(snapshot) = &result {
                request_live_reasoning(&client, &snapshot.session_id);
            }
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.history_seq != seq
                    || s.selected.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                s.loading_history = false;
                match result {
                    Ok(snapshot) => s.apply_resumed_session(snapshot, &requested),
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!(
                            "Reconnected, but the session could not be reattached: {}",
                            friendly_error(&error)
                        ));
                        s.drain_buffered_events();
                    }
                }
                tx.instant();
            });
        });
    }

    fn apply_resumed_session(&mut self, snapshot: SessionResumeResult, requested: &str) {
        let open_requests = snapshot.open_requests.clone();
        let snapshot_session_key = snapshot.session_key.clone();
        let snapshot_subscription = snapshot.subscription_id.clone();
        let snapshot_pending = snapshot.pending.clone();
        let snapshot_queue_held = snapshot.queue_held;
        let snapshot_info_pending = snapshot
            .info
            .as_ref()
            .and_then(|info| info.pending_submissions.clone());
        let snapshot_queue_fence = snapshot
            .replay_epoch
            .as_deref()
            .map(str::trim)
            .filter(|epoch| !epoch.is_empty())
            .zip(snapshot.last_sequence)
            .map(|(epoch, sequence)| QueueFence {
                epoch: epoch.to_owned(),
                sequence,
            });
        let SessionResumeResult {
            session_id,
            stored_session_id,
            messages,
            running,
            execution_generation,
            prompts,
            revision,
            info,
            last_sequence,
            replay_epoch,
            ..
        } = snapshot;
        if let Some(epoch) = replay_epoch
            .as_deref()
            .filter(|epoch| !epoch.trim().is_empty())
        {
            self.replay_epoch = Some(epoch.to_owned());
        }
        self.last_event_seq = last_sequence;
        self.runtime_session = Some(session_id.clone());
        self.selected = Some(
            stored_session_id
                .filter(|stored| !stored.is_empty())
                .unwrap_or_else(|| requested.to_owned()),
        );
        let stored_key = self
            .selected
            .clone()
            .unwrap_or_else(|| requested.to_owned());
        let subscription = snapshot_subscription
            .or_else(|| {
                self.active_session_items
                    .iter()
                    .find(|item| item.id == session_id)
                    .map(|item| item.session_key.clone())
                    .filter(|key| !key.trim().is_empty())
            })
            .or(snapshot_session_key)
            .map(|key| key.trim().to_owned())
            .filter(|key| !key.is_empty())
            .unwrap_or_else(|| session_id.clone());
        self.active_sessions.insert(
            stored_key.clone(),
            ActiveSessionEntry {
                runtime_id: session_id.clone(),
                subscription_id: subscription,
            },
        );
        self.current_active = Some(stored_key);
        self.pending_model = None;
        self.model_options_open = false;
        self.session_revision = revision;
        self.note_generation(execution_generation);
        if let Some(info) = info {
            self.apply_session_info(&info);
        }
        self.timeline.load_history(&messages);
        if self.transcript_search_open {
            self.transcript_search_changed();
        }
        self.seed_transcript_render_window();
        self.stream_reveal.clear();
        self.image_viewer = None;
        self.diagram_viewer = None;
        self.image_context_menu = None;
        self.sync_media();
        if let Some(id) = self.selected.clone() {
            self.request_transcript_results(&id);
        }
        self.fetch_command_catalog();
        self.loading_history = false;
        self.error = None;
        self.note = None;
        let running = running.unwrap_or(false);
        self.busy = running;
        self.can_stop = running && self.execution_generation.is_some();
        self.pending_approval = None;
        self.clear_clarify_prompts_keep_requests();
        self.server_request_submitting = false;
        self.reset_queue_state();
        self.reset_session_insights();
        let refresh_rollbacks_after_resume =
            std::mem::take(&mut self.rollback_refresh_after_resume);
        if refresh_rollbacks_after_resume {
            self.refresh_rollbacks();
        }
        if let Some(pending) = snapshot_pending {
            self.apply_pending_admissions(&pending, snapshot_queue_fence, snapshot_queue_held);
        } else if let Some(pending) = snapshot_info_pending {
            self.apply_partial_pending_admissions(
                &pending,
                snapshot_queue_fence,
                snapshot_queue_held,
            );
        } else if let Some(held) = snapshot_queue_held {
            self.queue_held = held;
        }
        self.replay_gap_pending = false;
        // Outstanding prompts arrive inside the snapshot on canonical owners; feed them through
        // the same handler as live events so approval and clarify cards are restored.
        for prompt in prompts {
            let Some(kind) = prompt
                .get("kind")
                .and_then(Value::as_str)
                .filter(|kind| matches!(*kind, "approval" | "clarify"))
            else {
                continue;
            };
            let event = GatewayEvent {
                kind: format!("{kind}.request"),
                session_id: Some(session_id.clone()),
                execution_generation: prompt.get("execution_generation").and_then(Value::as_i64),
                payload: prompt,
                ..GatewayEvent::default()
            };
            self.handle_event_inner(event);
            self.sync_media();
        }
        self.restore_open_server_requests(open_requests);
        self.request_session_info(&session_id);
        self.replay_events_since(session_id, last_sequence, replay_epoch);
    }

    /// Ask the gateway to replay session events published after the snapshot watermark, so a
    /// reconnect does not lose deltas or tool/approval updates that raced the resume snapshot.
    fn replay_events_since(
        &mut self,
        runtime_session_id: String,
        last_seen: Option<i64>,
        replay_epoch: Option<String>,
    ) {
        let Some(last_seen) = last_seen else {
            self.drain_buffered_events();
            return;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.drain_buffered_events();
            return;
        };
        self.replay_seq = self.replay_seq.wrapping_add(1);
        let seq = self.replay_seq;
        let generation = self.connect_gen;
        let expected_runtime = runtime_session_id.clone();
        let expected_selected = self.selected.clone();
        let params = events_since_params(
            &runtime_session_id,
            Some(last_seen),
            replay_epoch.as_deref(),
        );
        let spawned = rune::task::spawn("hermes session events replay", move || {
            let result = client
                .request("session.events.since", params)
                .and_then(|value| {
                    parse_value::<SessionEventsSinceResult>(value, "session.events.since")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.replay_seq != seq {
                    return;
                }
                if s.selected != expected_selected
                    && s.runtime_session.as_deref() != Some(expected_runtime.as_str())
                {
                    s.drain_buffered_events();
                    return;
                }
                s.finish_event_replay(result);
                tx.instant();
            });
        });
        if spawned.is_err() {
            self.note = Some("Reconnect event replay could not start.".to_owned());
            self.drain_buffered_events();
        }
    }

    /// A `session.replay_gap` means the gateway's replay ring cannot fill the gap. Refresh the
    /// attached session from a full snapshot instead of continuing with a transcript that may be
    /// missing events; without a live connection the note points the user at reopening it.
    fn refresh_after_replay_gap(&mut self) {
        if !self.replay_gap_pending {
            return;
        }
        self.replay_gap_pending = false;
        let can_refresh = self.phase == Phase::Ready
            && self.selected.is_some()
            && self.runtime_session.is_some()
            && self.client.is_some()
            && self.handle.is_some()
            && !self.loading_history
            && self.replay_gap_refreshes == 0;
        if can_refresh {
            self.replay_gap_refreshes = self.replay_gap_refreshes.saturating_add(1);
            self.note = Some("Refreshing the session after a replay gap…".to_owned());
            self.resume_active_session();
            if !self.loading_history {
                self.note = Some(
                    "The gateway could not replay every missed event; reopen the session to refresh."
                        .to_owned(),
                );
            }
        } else {
            self.note = Some(
                "The gateway could not replay every missed event; reopen the session to refresh."
                    .to_owned(),
            );
        }
    }

    fn drain_buffered_events(&mut self) {
        self.buffering_events = false;
        let buffered: Vec<GatewayEvent> = self.buffered_events.drain(..).collect();
        for event in buffered {
            self.handle_event(event);
        }
    }

    /// Apply a `session.events.since` answer, then live frames that arrived while the replay was
    /// in flight. The replay is ordered and capped at the answer's `latest_seq`; the monotonic
    /// sequence watermark drops duplicates between the two streams without creating a gap.
    fn finish_event_replay(&mut self, result: Result<SessionEventsSinceResult, ProtocolError>) {
        self.buffering_events = false;
        self.applying_replay = true;
        let buffered: Vec<GatewayEvent> = self.buffered_events.drain(..).collect();
        match result {
            Ok(replay) => {
                let actual_epoch = replay.epoch.trim();
                if !actual_epoch.is_empty() && self.replay_epoch.as_deref() != Some(actual_epoch) {
                    // A different server epoch means old sequence numbers are not comparable.
                    self.last_event_seq = None;
                    self.replay_epoch = Some(actual_epoch.to_owned());
                }
                if replay.truncated {
                    self.note = Some(
                        "Reconnect replay was truncated; some events may be missing. Reopen the session to refresh."
                            .to_owned(),
                    );
                } else {
                    let mut count = 0usize;
                    for raw in replay.events {
                        if let Ok(event) = serde_json::from_value::<GatewayEvent>(raw) {
                            self.handle_event(event);
                            count += 1;
                        }
                    }
                    if !self.replay_gap_pending
                        && replay.latest_seq > self.last_event_seq.unwrap_or(0)
                    {
                        self.last_event_seq = Some(replay.latest_seq);
                    }
                    if count > 0 && self.error.is_none() {
                        self.note = Some(format!("Replayed {count} missed event(s)."));
                    }
                }
            }
            Err(error) => {
                self.note = Some(format!(
                    "Reconnect event replay unavailable: {}",
                    friendly_error(&error)
                ));
            }
        }
        for event in buffered {
            self.handle_event(event);
        }
        self.applying_replay = false;
        if self.replay_gap_pending {
            self.refresh_after_replay_gap();
        }
    }

    /// Open a stored session and attach its live event stream from a full `session.resume`
    /// snapshot. Attaching means a turn already running on the gateway streams its deltas, tool
    /// rows and completion into the transcript immediately instead of needing a session switch
    /// to reload history; the agent itself still does no model work until a prompt is sent.
    pub fn select_session(&mut self, id: &str) {
        if matches!(self.phase, Phase::SignInRequired | Phase::Connecting) {
            return;
        }
        self.busy = false;
        self.can_stop = false;
        self.close_completions();
        self.pending_approval = None;
        self.clear_clarify_prompts();
        self.reset_queue_state();
        self.reset_session_insights();
        self.rollback_refresh_after_resume = false;
        self.replay_gap_refreshes = 0;
        self.close_transcript_search();
        self.pending_resume = false;
        self.reconnect_attempt = 0;
        self.auto_reconnect = false;
        self.loading_more_sessions = false;
        self.session_menu_open = false;
        self.pending_branch_message = None;
        self.branch_busy = false;
        self.confirm_delete = None;
        self.rename_open = false;
        self.agents_open = false;
        self.agent_busy = false;
        self.agent_error = None;
        self.agent_seq = self.agent_seq.wrapping_add(1);
        self.pending_model = None;
        self.active_model = None;
        self.session_revision = None;
        self.model_picker_open = false;
        self.model_search.clear();
        self.reset_session_policy_state();
        let row = self
            .sessions
            .iter()
            .find(|row| row.id == id)
            .cloned()
            .or_else(|| {
                self.session_search_hits
                    .iter()
                    .find(|row| row.id == id)
                    .cloned()
            });
        if self.current_active.as_deref() != Some(id) {
            self.detach_all_active("switching");
        }
        self.expanded_tool_groups.clear();
        self.expanded_tool_actions.clear();
        self.thought_expansion.clear();
        self.stream_reveal.clear();
        self.image_viewer = None;
        self.diagram_viewer = None;
        self.image_context_menu = None;
        self.clear_tool_action_preview();
        if self.demo {
            self.selected = Some(id.to_owned());
            self.title = row
                .map(|row| row.display_title().to_owned())
                .unwrap_or_else(|| "Session".to_owned());
            return;
        }
        let Some(row) = row else { return };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.selected = Some(id.to_owned());
        self.runtime_session = None;
        self.execution_generation = None;
        self.replay_gap_refreshes = 0;
        self.title = row.display_title().to_owned();
        self.timeline = Timeline::new();
        self.reset_transcript_render_window();
        self.pending_approval = None;
        self.clear_clarify_prompts();
        self.error = None;
        self.note = None;
        self.loading_history = true;
        self.buffering_events = true;
        self.buffered_events.clear();
        self.replay_gap_pending = false;
        self.applying_replay = false;
        self.history_seq += 1;
        let seq = self.history_seq;
        let generation = self.connect_gen;
        let requested = id.to_owned();
        let activate_unavailable = self.session_activate_unavailable;
        let _ = rune::task::spawn("hermes session open", move || {
            let (result, activate_unavailable) =
                request_session_snapshot(&requested, activate_unavailable, |method, params| {
                    client.request(method, params)
                });
            if let Ok(snapshot) = &result {
                request_live_reasoning(&client, &snapshot.session_id);
            }
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                s.session_activate_unavailable = activate_unavailable;
                if s.history_seq != seq || s.selected.as_deref() != Some(requested.as_str()) {
                    return;
                }
                s.loading_history = false;
                match result {
                    Ok(snapshot) => s.apply_resumed_session(snapshot, &requested),
                    Err(error) => {
                        s.buffering_events = false;
                        s.buffered_events.clear();
                        s.timeline = Timeline::new();
                        s.reset_transcript_render_window();
                        s.error = Some(format!(
                            "Could not load this transcript: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
        self.fetch_session_model();
    }

    pub fn new_chat(&mut self) {
        // Not while an automatic reconnect timer owns the attempt counter: starting a fresh draft
        // can wait until the connection is back (or explicitly fail/retry).
        if matches!(self.phase, Phase::SignInRequired | Phase::Connecting) {
            return;
        }
        self.replay_gap_refreshes = 0;
        self.busy = false;
        self.can_stop = false;
        if self.selected.is_some() {
            self.detach_all_active("new_chat");
        }
        self.pending_resume = false;
        self.reconnect_attempt = 0;
        self.auto_reconnect = false;
        self.session_archive_view = false;
        self.confirm_restore_session = None;
        self.pending_branch_message = None;
        self.branch_busy = false;
        self.loading_more_sessions = false;
        self.selected = None;
        self.runtime_session = None;
        self.execution_generation = None;
        self.session_revision = None;
        self.active_model = None;
        self.pending_model = None;
        self.model_picker_open = false;
        self.model_options_open = false;
        self.pending_model_confirmation = None;
        self.session_menu_open = false;
        self.confirm_delete = None;
        self.rename_open = false;
        self.reset_event_replay();
        self.model_search.clear();
        self.title = "New chat".to_owned();
        self.timeline = Timeline::new();
        self.reset_transcript_render_window();
        self.expanded_tool_groups.clear();
        self.expanded_tool_actions.clear();
        self.thought_expansion.clear();
        self.stream_reveal.clear();
        self.image_viewer = None;
        self.diagram_viewer = None;
        self.image_context_menu = None;
        self.clear_tool_action_preview();
        self.draft.clear();
        self.close_completions();
        self.close_transcript_search();
        self.pending_approval = None;
        self.clear_clarify_prompts();
        self.reset_queue_state();
        self.reset_session_insights();
        self.error = None;
        self.note = None;
        self.loading_history = false;
        self.loading_initial_chat = false;
        self.can_stop = false;
        self.history_seq += 1;
        if self.demo {
            self.auto_selected = true;
            self.note = Some(
                "New chat draft. Type a prompt; in live mode the session is created on first send."
                    .to_owned(),
            );
        }
    }

    pub fn toggle_session_menu(&mut self) {
        if self.busy || self.selected.is_none() || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        self.session_menu_open = !self.session_menu_open;
        if self.session_menu_open {
            self.profile_picker_open = false;
            self.model_picker_open = false;
            self.model_options_open = false;
            self.rename_open = false;
            self.confirm_delete = None;
        }
    }

    pub fn close_session_menu(&mut self) {
        self.session_menu_open = false;
    }

    pub fn pinned_session_ids(&self) -> &[String] {
        self.pinned_sessions
            .get(&self.profile)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn is_session_pinned(&self, id: &str) -> bool {
        self.pinned_session_ids().iter().any(|pinned| pinned == id)
    }

    /// Pin or unpin one loaded session for the active profile. Local preference is
    /// authoritative and persisted; stale ids in old preferences never affect the list.
    pub fn set_session_pinned(&mut self, id: &str, pinned: bool) {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        let known = self.sessions.iter().any(|row| row.id == id)
            || self.session_search_hits.iter().any(|row| row.id == id);
        if pinned && !known {
            self.error = Some("That session is no longer available.".to_owned());
            return;
        }
        let profile = self.profile.clone();
        let entry = self.pinned_sessions.entry(profile).or_default();
        if pinned {
            if !entry.iter().any(|existing| existing == id) {
                entry.push(id.to_owned());
            }
        } else {
            entry.retain(|existing| existing != id);
        }
        let remove_profile = entry.is_empty();
        if remove_profile {
            self.pinned_sessions.remove(&self.profile);
        }
        for row in self
            .sessions
            .iter_mut()
            .chain(self.session_search_hits.iter_mut())
        {
            if row.id == id {
                row.pinned = pinned;
            }
        }
        self.persist_preferences();
        self.note = Some(
            if pinned {
                "Session pinned."
            } else {
                "Session unpinned."
            }
            .to_owned(),
        );
        self.error = None;
    }

    /// Reorder one pinned session within the active profile (`delta` -1 = up, +1 = down).
    pub fn move_pinned_session(&mut self, id: &str, delta: isize) {
        let id = id.trim();
        if id.is_empty() || delta == 0 {
            return;
        }
        let profile = self.profile.clone();
        let Some(ids) = self.pinned_sessions.get_mut(&profile) else {
            return;
        };
        let Some(index) = ids.iter().position(|existing| existing == id) else {
            return;
        };
        let target =
            (index as isize + delta).clamp(0, ids.len().saturating_sub(1) as isize) as usize;
        if target == index {
            return;
        }
        let moved = ids.remove(index);
        ids.insert(target, moved);
        self.persist_preferences();
        self.note = Some("Pin order updated.".to_owned());
        self.error = None;
    }

    fn forget_pinned_session(&mut self, id: &str) {
        let profile = self.profile.clone();
        let mut changed = false;
        if let Some(ids) = self.pinned_sessions.get_mut(&profile) {
            let before = ids.len();
            ids.retain(|existing| existing != id);
            changed = ids.len() != before;
            if ids.is_empty() {
                self.pinned_sessions.remove(&profile);
            }
        }
        if changed {
            self.persist_preferences();
        }
    }

    fn order_pinned_sessions<'a>(&self, rows: Vec<&'a SessionRow>) -> Vec<&'a SessionRow> {
        let pinned_ids = self.pinned_session_ids();
        if pinned_ids.is_empty() || rows.is_empty() {
            return rows;
        }
        let mut remaining = rows;
        let mut ordered = Vec::with_capacity(remaining.len());
        for id in pinned_ids {
            if let Some(index) = remaining.iter().position(|row| row.id == *id) {
                ordered.push(remaining.remove(index));
            }
        }
        ordered.extend(remaining);
        ordered
    }

    pub fn visible_sessions(&self) -> Vec<&SessionRow> {
        let raw_query = self.session_search.text.trim();
        let query = raw_query.to_lowercase();
        // The gateway search query keeps the user's original casing; compare it exactly
        // (trimmed) while the local substring filter below stays case-insensitive.
        if !query.is_empty() && self.session_search_remote_query == raw_query {
            return self.order_pinned_sessions(self.session_search_hits.iter().collect());
        }
        let rows: Vec<&SessionRow> = self
            .sessions
            .iter()
            .filter(|row| {
                query.is_empty()
                    || row.id.to_lowercase().contains(&query)
                    || row.title.to_lowercase().contains(&query)
                    || row.preview.to_lowercase().contains(&query)
            })
            .collect();
        self.order_pinned_sessions(rows)
    }

    /// Debounced server-side sidebar search. Every edit invalidates older responses; a gateway
    /// answering `-32601` falls back to the local filter over the loaded sessions.
    pub fn schedule_session_search(&mut self) {
        self.session_search_seq = self.session_search_seq.wrapping_add(1);
        let seq = self.session_search_seq;
        let query = self.session_search.text.trim().to_owned();
        self.session_search_error = None;
        if query.is_empty() {
            self.session_search_hits.clear();
            self.session_search_remote_query.clear();
            self.session_search_loading = false;
            return;
        }
        self.session_search_loading = !self.demo;
        if self.demo {
            self.session_search_hits.clear();
            self.session_search_remote_query.clear();
            return;
        }
        let generation = self.connect_gen;
        if let Some(handle) = self.handle.clone() {
            let _ = rune::task::spawn_after(
                "hermes session search debounce",
                Duration::from_millis(180),
                move || {
                    handle.update(move |s, tx| {
                        if s.connect_gen != generation || s.session_search_seq != seq {
                            return;
                        }
                        s.perform_session_search(seq);
                        tx.instant();
                    });
                },
            );
        } else {
            self.perform_session_search(seq);
        }
    }

    fn perform_session_search(&mut self, seq: u64) {
        let query = self.session_search.text.trim().to_owned();
        if query.is_empty() || self.demo {
            self.session_search_loading = false;
            return;
        }
        let profile = self.profile.clone();
        let Some(handle) = self.handle.clone() else {
            self.session_search_loading = false;
            self.session_search_hits.clear();
            self.session_search_remote_query.clear();
            return;
        };
        let Some(client) = self.client_for_profile(&profile) else {
            self.session_search_loading = false;
            self.session_search_hits.clear();
            self.session_search_remote_query.clear();
            return;
        };
        let route = self.route_for_profile(&profile);
        let generation = self.connect_gen;
        let profile_for_ui = profile.clone();
        let profile_home = self
            .profiles
            .iter()
            .find(|row| row.name == profile)
            .map(|row| row.path.trim().to_owned())
            .filter(|path| !path.is_empty());
        let params = session_search_params(&query, 80);
        let _ = rune::task::spawn("hermes session search", move || {
            let rpc = client
                .request("session.search", params)
                .and_then(|value| parse_value::<SessionSearchResult>(value, "session.search"));
            let outcome = resolve_session_search(&rpc, || {
                route
                    .as_ref()
                    .ok_or_else(|| {
                        ProtocolError::Config("No live connection for this profile.".to_owned())
                    })
                    .and_then(|route| {
                        route.search_sessions_for_profile(
                            profile_home.as_deref(),
                            &query,
                            80,
                            Some(&profile),
                        )
                    })
            });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.session_search_seq != seq
                    || s.profile != profile_for_ui
                    || s.session_search.text.trim() != query
                {
                    return;
                }
                s.session_search_loading = false;
                match outcome {
                    SessionSearchOutcome::Results(result) => {
                        s.apply_session_search_result(query, result)
                    }
                    SessionSearchOutcome::LocalFallback => {
                        // Gateway without RPC or REST search: filter the loaded rows locally.
                        s.session_search_hits.clear();
                        s.session_search_remote_query.clear();
                        s.session_search_error = None;
                    }
                    SessionSearchOutcome::Failed(error) => {
                        s.session_search_hits.clear();
                        s.session_search_remote_query.clear();
                        s.session_search_error = Some(friendly_error(&error));
                    }
                }
                tx.instant();
            });
        });
    }

    fn apply_session_search_result(&mut self, query: String, result: SessionSearchResult) {
        let mut rows: Vec<SessionRow> = Vec::new();
        let mut seen = HashSet::new();
        for hit in &result.results {
            let row = session_row_from_search_hit(hit);
            if !row.id.trim().is_empty() && seen.insert(row.id.clone()) {
                rows.push(row);
            }
        }
        self.session_search_hits = rows;
        self.session_search_remote_query = query;
        self.session_search_error = None;
        self.session_search_loading = false;
    }

    pub fn open_transcript_search(&mut self) {
        self.transcript_search_open = true;
        self.transcript_search_index = 0;
        self.transcript_search_changed();
    }

    pub fn close_transcript_search(&mut self) {
        self.transcript_search_open = false;
        self.transcript_search.clear();
        self.transcript_search_hits.clear();
        self.transcript_search_index = 0;
    }

    pub fn transcript_search_changed(&mut self) {
        let query = self.transcript_search.text.trim().to_lowercase();
        self.transcript_search_hits.clear();
        self.transcript_search_index = 0;
        if query.is_empty() {
            return;
        }
        for (index, entry) in self.timeline.entries().iter().enumerate() {
            if entry.text.to_lowercase().contains(&query) {
                self.transcript_search_hits.push(index);
            }
        }
    }

    pub fn transcript_search_next(&mut self, delta: i32) {
        let count = self.transcript_search_hits.len();
        if count == 0 {
            self.transcript_search_index = 0;
            return;
        }
        self.transcript_search_index =
            (self.transcript_search_index as i32 + delta).rem_euclid(count as i32) as usize;
    }

    pub fn begin_rename_session(&mut self) {
        if self.busy {
            return;
        }
        let Some(row) = self
            .selected
            .as_deref()
            .and_then(|id| self.sessions.iter().find(|row| row.id == id))
        else {
            self.error = Some("Select a session first.".to_owned());
            return;
        };
        self.rename_draft = TextEdit::new(row.display_title());
        self.rename_open = true;
        self.confirm_delete = None;
        self.session_menu_open = false;
        self.error = None;
    }

    pub fn cancel_rename_session(&mut self) {
        self.rename_open = false;
        self.rename_draft.clear();
    }

    pub fn commit_rename_session(&mut self) {
        let title = self.rename_draft.text.trim().to_owned();
        if title.is_empty() {
            self.error = Some("Enter a session title.".to_owned());
            return;
        }
        self.rename_open = false;
        self.rename_session(title);
    }

    fn rename_session(&mut self, title: String) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.title = title.clone();
        if let Some(row) = self.sessions.iter_mut().find(|row| row.id == id) {
            row.title = title.clone();
        }
        if self.demo {
            self.note = Some("Demo: session renamed locally.".to_owned());
            return;
        }
        self.start_session_action(SessionAction::Rename(title));
    }

    pub fn archive_current(&mut self) {
        if self.busy || self.selected.is_none() {
            return;
        }
        if self.demo {
            if let Some(id) = self.selected.clone() {
                if let Some(index) = self.sessions.iter().position(|row| row.id == id) {
                    let mut row = self.sessions.remove(index);
                    row.archived = true;
                    self.archived_sessions.retain(|existing| existing.id != id);
                    self.archived_sessions.insert(0, row);
                    self.archived_sessions_total = self.archived_sessions.len() as i64;
                }
                self.sessions.retain(|row| row.id != id);
                self.forget_pinned_session(&id);
                self.clear_active_after_removal();
                self.note = Some("Demo: session archived locally.".to_owned());
            }
            return;
        }
        self.start_session_action(SessionAction::Archive(true));
    }

    pub fn branch_current(&mut self) {
        if self.busy || self.selected.is_none() {
            return;
        }
        if self.demo {
            self.note = Some("Demo: branch created locally.".to_owned());
            return;
        }
        self.start_session_action(SessionAction::Branch(None));
    }

    /// Branch from a durable user/assistant message. If a turn is running or the composer has
    /// unsaved text, stage confirmation first; otherwise start immediately.
    pub fn request_branch_from_message(&mut self, index: usize) {
        if self.branch_busy {
            return;
        }
        let Some(entry) = self.timeline.entries().get(index).cloned() else {
            return;
        };
        if !matches!(
            entry.role,
            hermes_protocol::EntryRole::User | hermes_protocol::EntryRole::Assistant
        ) {
            return;
        }
        let Some(row_id) = entry.row_id else {
            self.error = Some(
                "This message has no durable row id yet; reopen the conversation and try again."
                    .to_owned(),
            );
            return;
        };
        self.error = None;
        if self.busy || !self.draft.text.trim().is_empty() {
            self.pending_branch_message = Some(PendingBranchMessage {
                entry_id: entry.id,
                row_id,
                label: if entry.role == hermes_protocol::EntryRole::User {
                    "user message"
                } else {
                    "assistant reply"
                }
                .to_owned(),
            });
            self.note = Some("Confirm branching from this message.".to_owned());
            return;
        }
        self.start_branch_from_message(&entry.id, row_id);
    }

    pub fn cancel_branch_from_message(&mut self) {
        self.pending_branch_message = None;
    }

    pub fn confirm_branch_from_message(&mut self) {
        let Some(pending) = self.pending_branch_message.take() else {
            return;
        };
        if !self
            .timeline
            .entries()
            .iter()
            .any(|entry| entry.id == pending.entry_id && entry.row_id == Some(pending.row_id))
        {
            self.error = Some("That message is no longer in this transcript.".to_owned());
            return;
        }
        self.start_branch_from_message(&pending.entry_id, pending.row_id);
    }

    fn start_branch_from_message(&mut self, entry_id: &str, row_id: i64) {
        let _ = entry_id;
        self.pending_branch_message = None;
        if row_id <= 0 {
            self.error = Some("That message has no durable row to branch from.".to_owned());
            return;
        }
        if self.demo {
            self.note = Some("Demo: branch created locally from this message.".to_owned());
            self.error = None;
            return;
        }
        let Some(selected) = self.selected.clone() else {
            self.error = Some("Open a conversation before branching from a message.".to_owned());
            return;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.error = Some("Branching from a message needs a connected gateway.".to_owned());
            return;
        };
        let runtime = self.runtime_session.clone();
        let revision = self.session_revision;
        let execution_generation = self.execution_generation;
        let connect_gen = self.connect_gen;
        let profile = self.profile.clone();
        self.branch_busy = true;
        self.note = Some("Creating branch from message…".to_owned());
        self.error = None;
        let selected_for_ui = selected.clone();
        let profile_for_ui = profile.clone();
        let _ = rune::task::spawn("hermes branch from message", move || {
            let result = (|| -> Result<ModelMutationReceipt, ProtocolError> {
                let fence = ensure_live_session_blocking(
                    &client,
                    Some(selected),
                    runtime,
                    revision,
                    execution_generation,
                )?;
                let value = client.request(
                    "session.mutate",
                    branch_mutate_params_with_through(
                        &fence.runtime_id,
                        fence.revision,
                        fence.execution_generation,
                        None,
                        Some(row_id),
                        &fresh_id("branch"),
                    ),
                )?;
                parse_value(value, "session.mutate")
            })();
            handle.update(move |s, tx| {
                s.branch_busy = false;
                if s.connect_gen != connect_gen || s.profile != profile_for_ui {
                    tx.instant();
                    return;
                }
                s.complete_branch_from_message(&selected_for_ui, result);
                tx.instant();
            });
        });
    }

    fn complete_branch_from_message(
        &mut self,
        selected_before: &str,
        result: Result<ModelMutationReceipt, ProtocolError>,
    ) {
        match result {
            Ok(receipt) => {
                let branch_id = receipt
                    .branched_session_id
                    .clone()
                    .filter(|id| !id.trim().is_empty());
                let title = receipt
                    .title
                    .clone()
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| "Branched chat".to_owned());
                self.error = None;
                let Some(branch_id) = branch_id else {
                    self.note = Some("Branch created.".to_owned());
                    self.refresh_sessions();
                    return;
                };
                if !self.sessions.iter().any(|row| row.id == branch_id) {
                    self.sessions.insert(
                        0,
                        SessionRow {
                            id: branch_id.clone(),
                            title: title.clone(),
                            source: "desktop".to_owned(),
                            model: self
                                .active_model
                                .as_ref()
                                .map(|model| model.model.clone())
                                .unwrap_or_default(),
                            ..SessionRow::default()
                        },
                    );
                    self.sessions_total = self.sessions_total.max(self.sessions.len() as i64);
                }
                if self.selected.as_deref() == Some(selected_before) {
                    self.select_session(&branch_id);
                    self.note = Some(format!("Branch created: {branch_id}."));
                    self.refresh_sessions();
                } else {
                    self.note = Some(format!("Branch created: {branch_id}."));
                    self.refresh_sessions();
                }
            }
            Err(error) => {
                self.note = None;
                self.error = Some(if is_unsupported_message_branch(&error) {
                    "This gateway does not support branching from a message; update the gateway or use Branch in the session menu.".to_owned()
                } else {
                    format!(
                        "Could not branch from this message: {}",
                        friendly_error(&error)
                    )
                });
            }
        }
    }

    pub fn compress_current(&mut self, focus: Option<String>) {
        if self.busy || self.selected.is_none() {
            return;
        }
        if self.demo {
            self.note = Some("Demo: compressed transcript locally.".to_owned());
            return;
        }
        self.start_session_action(SessionAction::Compress(focus));
    }

    pub fn request_delete_current(&mut self) {
        if self.busy {
            return;
        }
        self.confirm_delete = self.selected.clone();
        self.rename_open = false;
        self.session_menu_open = false;
    }

    pub fn cancel_delete_session(&mut self) {
        self.confirm_delete = None;
    }

    pub fn confirm_delete_session(&mut self) {
        let Some(id) = self.confirm_delete.take() else {
            return;
        };
        if self.selected.as_deref() != Some(id.as_str()) {
            self.error = Some(
                "That session is no longer selected. Reopen its menu to delete it.".to_owned(),
            );
            return;
        }
        if self.demo {
            self.sessions.retain(|row| row.id != id);
            self.forget_pinned_session(&id);
            if self.selected.as_deref() == Some(id.as_str()) {
                self.clear_active_after_removal();
            }
            self.note = Some("Demo: session deleted locally.".to_owned());
            return;
        }
        self.start_session_action(SessionAction::Delete);
    }

    fn clear_active_after_removal(&mut self) {
        self.detach_all_active("removed");
        self.history_seq = self.history_seq.wrapping_add(1);
        self.busy = false;
        self.can_stop = false;
        self.selected = None;
        self.runtime_session = None;
        self.execution_generation = None;
        self.session_revision = None;
        self.title = "New chat".to_owned();
        self.timeline = Timeline::new();
        self.reset_transcript_render_window();
        self.stream_reveal.clear();
        self.image_viewer = None;
        self.diagram_viewer = None;
        self.pending_approval = None;
        self.clear_clarify_prompts();
        self.reset_queue_state();
        self.reset_session_insights();
        self.close_transcript_search();
        self.pending_resume = false;
        self.attachments.clear();
        self.editing = None;
        self.auto_selected = false;
        self.session_menu_open = false;
        self.pending_branch_message = None;
        self.branch_busy = false;
        self.reset_event_replay();
        self.media = crate::media::MediaStore::default();
        self.media_players.clear();
        self.right_sidebar_open = false;
        self.right_sidebar_width = RIGHT_SIDEBAR_DEFAULT_WIDTH;
        self.right_sidebar_tabs = vec![RightSidebarTab::Agent];
        self.right_sidebar_active = 0;
        self.image_context_menu = None;
    }

    fn start_session_action(&mut self, action: SessionAction) {
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let selected = self.selected.clone();
        let runtime = self.runtime_session.clone();
        let revision = self.session_revision;
        let execution_generation = self.execution_generation;
        self.busy = true;
        self.can_stop = false;
        self.note = Some(
            match &action {
                SessionAction::Rename(_) => "Renaming session…",
                SessionAction::Archive(_) => "Archiving session…",
                SessionAction::Branch(_) => "Creating branch…",
                SessionAction::Compress(_) => "Compressing conversation…",
                SessionAction::Delete => "Deleting session…",
            }
            .to_owned(),
        );
        self.session_action_seq += 1;
        let seq = self.session_action_seq;
        let connect_gen = self.connect_gen;
        let view_seq = self.history_seq;
        let action_for_blocking = action.clone();
        let action_for_ui = action;
        let _ = rune::task::spawn("hermes session action", move || {
            let outcome = session_action_blocking(
                &client,
                selected,
                runtime,
                revision,
                execution_generation,
                action_for_blocking,
            );
            handle.update(move |s, tx| {
                if s.connect_gen != connect_gen
                    || s.session_action_seq != seq
                    || s.history_seq != view_seq
                {
                    return;
                }
                s.busy = false;
                s.note = None;
                match outcome {
                    Ok(outcome) => {
                        let active_id = s.selected.clone();
                        s.runtime_session = Some(outcome.runtime_id.clone());
                        if let Some(key) = s.current_active.clone()
                            && let Some(entry) = s.active_sessions.get_mut(&key)
                        {
                            entry.runtime_id = outcome.runtime_id.clone();
                        }
                        s.session_revision = Some(outcome.revision);
                        s.note_generation(Some(outcome.execution_generation));
                        if !matches!(action_for_ui, SessionAction::Delete) {
                            s.request_session_info(&outcome.runtime_id);
                        }
                        match action_for_ui {
                            SessionAction::Rename(title) => {
                                s.title = title;
                                s.note = Some("Session renamed.".to_owned());
                            }
                            SessionAction::Archive(_) => {
                                if let Some(id) = active_id.clone() {
                                    s.sessions.retain(|row| row.id != id);
                                    s.forget_pinned_session(&id);
                                    s.clear_active_after_removal();
                                }
                                s.sessions_total = s.sessions.len() as i64;
                                s.note = Some("Session archived.".to_owned());
                                s.refresh_sessions();
                            }
                            SessionAction::Branch(_) => {
                                let receipt: ModelMutationReceipt =
                                    parse_value(outcome.value.clone(), "session.mutate")
                                        .unwrap_or_default();
                                let branch_id = receipt
                                    .branched_session_id
                                    .unwrap_or_else(|| "new branch".to_owned());
                                s.note = Some(format!(
                                    "Branch created: {branch_id}. It appears in the session list."
                                ));
                                s.refresh_sessions();
                            }
                            SessionAction::Compress(_) => {
                                let result: SessionCompressResult =
                                    parse_value(outcome.value.clone(), "session.mutate")
                                        .unwrap_or_default();
                                if let Some(messages) = result.messages {
                                    s.timeline.load_history(&messages);
                                    s.seed_transcript_render_window();
                                    s.sync_media();
                                    if let Some(id) = active_id.clone() {
                                        s.request_transcript_results(&id);
                                    }
                                } else if let Some(id) = active_id.clone() {
                                    s.select_session(&id);
                                }
                                s.note = Some(
                                    result
                                        .message
                                        .filter(|message| !message.trim().is_empty())
                                        .unwrap_or_else(|| {
                                            format!(
                                                "Conversation compacted ({} → {} messages).",
                                                result.before_messages.unwrap_or_default(),
                                                result.after_messages.unwrap_or_default()
                                            )
                                        }),
                                );
                            }
                            SessionAction::Delete => {
                                let removed =
                                    active_id.clone().or(outcome.stored_session_id.clone());
                                if let Some(id) = removed {
                                    s.sessions.retain(|row| row.id != id);
                                    s.forget_pinned_session(&id);
                                    if s.selected.as_deref() == Some(id.as_str()) {
                                        s.clear_active_after_removal();
                                    }
                                }
                                s.sessions_total = s.sessions.len() as i64;
                                s.note = Some("Session deleted.".to_owned());
                                s.refresh_sessions();
                            }
                        }
                        s.error = None;
                    }
                    Err(error) => {
                        s.error =
                            Some(format!("Session action failed: {}", friendly_error(&error)));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn undo_last_turn(&mut self) {
        if self.busy {
            return;
        }
        let Some(index) = self.timeline.last_editable_prompt_index() else {
            let has_prompt = self
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.role == hermes_protocol::EntryRole::User);
            self.note = Some(
                if has_prompt {
                    "Nothing to undo: the latest turn came from a background process."
                } else {
                    "Nothing to undo."
                }
                .to_owned(),
            );
            return;
        };
        let Some(entry) = self.timeline.entries().get(index).cloned() else {
            return;
        };
        if self.demo {
            self.timeline.truncate_from(index);
            self.reset_transcript_render_window();
            self.stream_reveal.clear();
            self.image_viewer = None;
            self.diagram_viewer = None;
            self.note = Some("Demo: last turn undone.".to_owned());
            return;
        }
        let Some(row_id) = entry.row_id else {
            self.error = Some(
                "The last turn has no durable row id yet; reopen the conversation and try again."
                    .to_owned(),
            );
            return;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let selected = self.selected.clone();
        let runtime = self.runtime_session.clone();
        let revision = self.session_revision;
        let execution_generation = self.execution_generation;
        self.busy = true;
        self.can_stop = false;
        self.note = Some("Undoing last turn…".to_owned());
        self.session_action_seq += 1;
        let seq = self.session_action_seq;
        let connect_gen = self.connect_gen;
        let view_seq = self.history_seq;
        let _ = rune::task::spawn("hermes session undo", move || {
            let outcome = (|| -> Result<SessionActionResult, ProtocolError> {
                let fence = ensure_live_session_blocking(
                    &client,
                    selected,
                    runtime,
                    revision,
                    execution_generation,
                )?;
                let value = client.request(
                    "session.mutate",
                    rewind_mutate_params(
                        &fence.runtime_id,
                        fence.revision,
                        fence.execution_generation,
                        row_id,
                        &fresh_id("rewind"),
                    ),
                )?;
                let receipt: ModelMutationReceipt = parse_value(value.clone(), "session.mutate")?;
                Ok(SessionActionResult {
                    runtime_id: fence.runtime_id,
                    stored_session_id: fence.stored_session_id,
                    revision: receipt.revision.unwrap_or(fence.revision),
                    execution_generation: receipt
                        .execution_generation
                        .unwrap_or(fence.execution_generation),
                    value,
                })
            })();
            handle.update(move |s, tx| {
                if s.connect_gen != connect_gen
                    || s.session_action_seq != seq
                    || s.history_seq != view_seq
                {
                    return;
                }
                s.busy = false;
                s.note = None;
                match outcome {
                    Ok(outcome) => {
                        s.runtime_session = Some(outcome.runtime_id.clone());
                        s.session_revision = Some(outcome.revision);
                        s.note_generation(Some(outcome.execution_generation));
                        s.request_session_info(&outcome.runtime_id);
                        s.timeline.truncate_from(index);
                        s.reset_transcript_render_window();
                        s.stream_reveal.clear();
                        s.image_viewer = None;
                        s.diagram_viewer = None;
                        s.note = Some("Undid the last turn.".to_owned());
                        s.error = None;
                    }
                    Err(error) => {
                        s.error = Some(format!("Undo failed: {}", friendly_error(&error)));
                    }
                }
                tx.instant();
            });
        });
    }

    fn detach_all_active(&mut self, reason: &str) {
        let entries: Vec<ActiveSessionEntry> =
            self.active_sessions.drain().map(|(_, v)| v).collect();
        self.current_active = None;
        for entry in entries {
            self.spawn_session_detach(&entry, reason);
        }
    }

    fn spawn_session_detach(&self, entry: &ActiveSessionEntry, reason: &str) {
        if self.demo || self.phase != Phase::Ready {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        if entry.runtime_id.trim().is_empty() || entry.subscription_id.trim().is_empty() {
            return;
        }
        let generation = self.connect_gen;
        let params = session_detach_params(&entry.runtime_id, &entry.subscription_id, Some(reason));
        let _ = rune::task::spawn("hermes session detach", move || {
            let result = client.request("session.detach", params);
            if let Err(error) = result
                && !error.is_method_not_found()
            {
                handle.update(move |s, tx| {
                    if s.connect_gen != generation {
                        return;
                    }
                    if s.note.is_none() {
                        s.note = Some(format!(
                            "Could not detach the previous session: {}",
                            friendly_error(&error)
                        ));
                    }
                    tx.instant();
                });
            }
        });
    }

    fn fetch_active_sessions(&mut self) {
        if self.demo {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let generation = self.connect_gen;
        let current = self.runtime_session.clone();
        let params = session_active_list_params(current.as_deref());
        let _ = rune::task::spawn("hermes active sessions", move || {
            let result = client
                .request("session.active_list", params)
                .and_then(|value| {
                    parse_value::<SessionActiveListResult>(value, "session.active_list")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                if let Ok(result) = result {
                    s.apply_active_list(result);
                }
                tx.instant();
            });
        });
    }

    fn apply_active_list(&mut self, result: SessionActiveListResult) {
        self.active_session_items = result.sessions;
        let current_runtime = self.runtime_session.clone();
        if let Some(key) = self.current_active.clone()
            && let Some(entry) = self.active_sessions.get_mut(&key)
            && let Some(item) = self
                .active_session_items
                .iter()
                .find(|item| Some(item.id.as_str()) == current_runtime.as_deref())
            && !item.session_key.trim().is_empty()
        {
            entry.subscription_id = item.session_key.clone();
        }
    }

    fn request_session_info(&mut self, session_id: &str) {
        if self.demo || session_id.trim().is_empty() {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        let requested = session_id.trim().to_owned();
        let params = session_info_params(&requested);
        let _ = rune::task::spawn("hermes session info", move || {
            let result = client
                .request("session.info", params)
                .and_then(|value| parse_value::<SessionInfoResult>(value, "session.info"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                let Ok(info) = result else {
                    return;
                };
                s.apply_session_info_response(&requested, view_seq, info);
                tx.instant();
            });
        });
    }

    fn apply_session_info_response(
        &mut self,
        requested: &str,
        view_seq: u64,
        info: SessionInfoResult,
    ) {
        if self.history_seq != view_seq {
            return;
        }
        if let Some(stored) = info
            .stored_session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            && let Some(row) = self.sessions.iter_mut().find(|row| row.id == stored)
        {
            if let Some(title) = info
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
            {
                row.title = title.to_owned();
                if self.selected.as_deref() == Some(stored) {
                    self.title = title.to_owned();
                }
            }
            if let Some(model) = info
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty())
            {
                row.model = model.to_owned();
            }
        }
        let matches_active = self.runtime_session.as_deref() == Some(requested)
            || self.selected.as_deref() == Some(requested)
            || info
                .stored_session_id
                .as_deref()
                .is_some_and(|stored| self.selected.as_deref() == Some(stored));
        if matches_active && !self.loading_history {
            if let Some(lite) = info.info_lite() {
                self.apply_session_info(&lite);
            }
            if let Some(revision) = info.revision {
                self.session_revision = Some(revision);
            }
            if let Some(generation) = info.execution_generation {
                self.note_generation(Some(generation));
            }
            if let Some(epoch) = info
                .replay_epoch
                .as_deref()
                .map(str::trim)
                .filter(|epoch| !epoch.is_empty())
                && self.replay_epoch.is_none()
            {
                self.replay_epoch = Some(epoch.to_owned());
            }
        }
    }

    pub fn suggested_export_filename(&self) -> String {
        let raw = if !self.title.trim().is_empty() {
            self.title.trim()
        } else {
            self.selected.as_deref().unwrap_or("transcript")
        };
        let mut name: String = raw
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                    ch
                } else if ch.is_whitespace() {
                    '-'
                } else {
                    '\0'
                }
            })
            .filter(|ch| *ch != '\0')
            .collect();
        while name.contains("--") {
            name = name.replace("--", "-");
        }
        let name = name.trim_matches('-');
        let stem = if name.is_empty() { "session" } else { name };
        format!("{stem}.md")
    }

    fn entry_role_label(role: hermes_protocol::EntryRole) -> &'static str {
        match role {
            hermes_protocol::EntryRole::User => "User",
            hermes_protocol::EntryRole::Assistant => "Assistant",
            hermes_protocol::EntryRole::Reasoning => "Reasoning",
            hermes_protocol::EntryRole::Tool => "Tool",
            hermes_protocol::EntryRole::Process => "Process",
            hermes_protocol::EntryRole::System => "System",
        }
    }

    /// Local Markdown rendering of the loaded transcript, used for clipboard copy and as the
    /// fallback when a gateway does not implement `session.export`.
    pub fn transcript_markdown(&self) -> String {
        let title = if self.title.trim().is_empty() {
            "Conversation"
        } else {
            self.title.trim()
        };
        let mut out = format!("# {title}\n");
        for entry in self.timeline.entries() {
            let text = entry.text.trim();
            if text.is_empty() && entry.attachments.is_empty() {
                continue;
            }
            out.push_str("\n## ");
            out.push_str(Self::entry_role_label(entry.role));
            out.push_str("\n\n");
            if !text.is_empty() {
                out.push_str(text);
                out.push('\n');
            }
            if !entry.attachments.is_empty() {
                out.push_str("\nAttachments: ");
                out.push_str(&entry.attachments.join(", "));
                out.push('\n');
            }
        }
        out
    }

    pub fn fallback_session_export(&self) -> SessionExportResult {
        SessionExportResult {
            format: "markdown".to_owned(),
            filename: self.suggested_export_filename(),
            content: self.transcript_markdown(),
        }
    }

    /// Export the current conversation to `path`. Prefers the gateway's rendered `session.export`
    /// answer and falls back to the local Markdown transcript for demo/old gateways. The fallback
    /// is snapshotted when the export starts, and the file write always runs off the UI thread
    /// when an app handle is available.
    pub fn export_session_to_path(&mut self, path: &std::path::Path) {
        let Some(session_id) = self
            .selected
            .clone()
            .or_else(|| self.runtime_session.clone())
        else {
            self.error = Some("Select a session to export.".to_owned());
            return;
        };
        let path = path.to_path_buf();
        let fallback = self.fallback_session_export();
        if self.demo {
            self.save_export_without_rpc(fallback, path);
            return;
        }
        let profile = self.profile.clone();
        let key = self.active_connection_key();
        let Some(client) = self.client_for_profile(&profile) else {
            self.save_export_without_rpc(fallback, path);
            return;
        };
        let Some(handle) = self.handle.clone() else {
            self.save_export_without_rpc(fallback, path);
            return;
        };
        let generation = self.connect_gen;
        self.note = Some("Exporting transcript…".to_owned());
        self.error = None;
        let _ = rune::task::spawn("hermes session export", move || {
            let result = client
                .request(
                    "session.export",
                    session_export_params(&session_id, Some("markdown")),
                )
                .and_then(|value| parse_value::<SessionExportResult>(value, "session.export"));
            let result = resolve_session_export_result(result, fallback);
            let outcome = save_session_export_file(&path, result);
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.profile != profile
                    || key
                        .as_deref()
                        .is_some_and(|key| s.active_connection_key().as_deref() != Some(key))
                {
                    return;
                }
                s.apply_export_outcome(outcome, &path);
                tx.instant();
            });
        });
    }

    fn save_export_without_rpc(&mut self, fallback: SessionExportResult, path: std::path::PathBuf) {
        if let Some(handle) = self.handle.clone() {
            let generation = self.connect_gen;
            let path_for_task = path.clone();
            let _ = rune::task::spawn("hermes session export", move || {
                let outcome = save_session_export_file(&path_for_task, Ok(fallback));
                handle.update(move |s, tx| {
                    if s.connect_gen != generation {
                        return;
                    }
                    s.apply_export_outcome(outcome, &path_for_task);
                    tx.instant();
                });
            });
            return;
        }
        // Headless/unit-test callers without a runtime handle complete synchronously.
        let outcome = save_session_export_file(&path, Ok(fallback));
        self.apply_export_outcome(outcome, &path);
    }

    fn apply_export_outcome(&mut self, outcome: Result<(), String>, path: &std::path::Path) {
        match outcome {
            Ok(()) => {
                self.error = None;
                self.note = Some(format!("Transcript exported to {}", path.display()));
            }
            Err(message) => {
                self.note = None;
                self.error = Some(message);
            }
        }
    }

    pub fn close_completions(&mut self) {
        self.completion = ComposerCompletion::default();
        self.completion_seq = self.completion_seq.wrapping_add(1);
    }

    /// Debounced refresh after any composer edit/cursor movement. Invalidates in-flight
    /// completion responses immediately, then asks again after the debounce window.
    pub fn schedule_completion_refresh(&mut self) {
        self.completion_seq = self.completion_seq.wrapping_add(1);
        self.completion_debounce_seq = self.completion_debounce_seq.wrapping_add(1);
        let debounce = self.completion_debounce_seq;
        let generation = self.connect_gen;
        if let Some(handle) = self.handle.clone() {
            let _ = rune::task::spawn_after(
                "hermes completion debounce",
                Duration::from_millis(70),
                move || {
                    handle.update(move |s, tx| {
                        if s.connect_gen == generation && s.completion_debounce_seq == debounce {
                            s.refresh_completions();
                            tx.instant();
                        }
                    });
                },
            );
        } else {
            self.refresh_completions();
        }
    }

    /// Recompute the token at the cursor and populate/refresh the completion popover.
    pub fn refresh_completions(&mut self) {
        let text = self.draft.text.clone();
        let cursor = cursor_byte_boundary(&text, self.draft.focus);
        let selection = (self.draft.anchor, self.draft.focus);
        if selection.0 != selection.1
            || (!self.demo && (self.phase != Phase::Ready || self.loading_history))
        {
            self.close_completions();
            return;
        }
        let Some((trigger, query, token_start, token_end)) = detect_completion_token(&text, cursor)
        else {
            self.close_completions();
            return;
        };
        if self.completion.open
            && !self.completion.loading
            && self.completion.trigger == Some(trigger)
            && self.completion.query == query
            && self.completion.token_start == token_start
            && self.completion.token_end == token_end
        {
            return;
        }
        let mut next = ComposerCompletion {
            open: true,
            trigger: Some(trigger),
            query: query.clone(),
            token_start,
            token_end,
            loading: true,
            ..ComposerCompletion::default()
        };
        if self.demo {
            next.items = match trigger {
                CompletionTrigger::Slash => demo_slash_items(&query),
                CompletionTrigger::At => demo_at_items(&query),
                CompletionTrigger::History => Vec::new(),
            };
            next.replace_from = None;
            next.loading = false;
            self.completion = next;
            return;
        }
        if trigger == CompletionTrigger::Slash
            && query == "/"
            && let Some(catalog) = &self.command_catalog
        {
            next.items = catalog
                .entries()
                .into_iter()
                .map(|entry| CompletionItem {
                    text: entry.text.clone(),
                    display: entry.text,
                    meta: entry.meta,
                    kind: entry.kind,
                })
                .collect();
            next.replace_from = Some(1);
            next.loading = false;
            self.completion = next;
            return;
        }
        let Some(client) = self.client.clone() else {
            next.loading = false;
            self.completion = next;
            return;
        };
        let Some(handle) = self.handle.clone() else {
            next.loading = false;
            self.completion = next;
            return;
        };
        self.completion_seq = self.completion_seq.wrapping_add(1);
        let seq = self.completion_seq;
        let generation = self.connect_gen;
        let runtime = self.runtime_session.clone();
        self.completion = next;
        let params = match trigger {
            CompletionTrigger::Slash => complete_slash_params(&query, runtime.as_deref()),
            CompletionTrigger::At => complete_path_params(&query, runtime.as_deref(), None),
            CompletionTrigger::History => return,
        };
        let _ = rune::task::spawn("hermes composer completion", move || {
            let result: Result<(Vec<CompletionItem>, Option<usize>), ProtocolError> = match trigger
            {
                CompletionTrigger::Slash => client
                    .request("complete.slash", params)
                    .and_then(|value| parse_value::<CompleteSlashResult>(value, "complete.slash"))
                    .map(|result| (result.items, result.replace_from)),
                CompletionTrigger::At => client
                    .request("complete.path", params)
                    .and_then(|value| parse_value::<CompletionItemsResult>(value, "complete.path"))
                    .map(|result| (result.items, None)),
                CompletionTrigger::History => Ok((Vec::new(), None)),
            };
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.completion_seq != seq
                    || !s.completion.open
                    || s.completion.trigger != Some(trigger)
                    || s.completion.query != query
                {
                    return;
                }
                match result {
                    Ok((items, replace_from)) => {
                        s.apply_completion_result(items, replace_from, None);
                    }
                    Err(error) if error.is_method_not_found() => {
                        if trigger == CompletionTrigger::Slash {
                            s.command_catalog_supported = Some(false);
                        }
                        let items = match trigger {
                            CompletionTrigger::Slash => {
                                local_slash_items(&query, s.command_catalog.as_ref())
                            }
                            CompletionTrigger::At | CompletionTrigger::History => Vec::new(),
                        };
                        s.apply_completion_result(items, None, None);
                    }
                    Err(error) => {
                        s.apply_completion_result(Vec::new(), None, Some(friendly_error(&error)));
                    }
                }
                tx.instant();
            });
        });
    }

    fn apply_completion_result(
        &mut self,
        items: Vec<CompletionItem>,
        replace_from: Option<usize>,
        error: Option<String>,
    ) {
        self.completion.items = items;
        self.completion.selected = 0;
        self.completion.replace_from = replace_from;
        self.completion.loading = false;
        self.completion.error = error;
    }

    /// True when the highlighted completion item exactly equals the typed token (for example
    /// `/help`), so Enter should submit instead of rewriting the same text.
    pub fn completion_selected_matches_token(&self) -> bool {
        let Some(item) = self.completion.items.get(self.completion.selected) else {
            return false;
        };
        let text = &self.draft.text;
        let cursor = cursor_byte_boundary(text, self.draft.focus);
        let Some((_, _, start, end)) = detect_completion_token(text, cursor) else {
            return false;
        };
        let Some(token) = text.get(start..end) else {
            return false;
        };
        !token.trim().is_empty() && item.text.trim() == token.trim()
    }

    pub fn completion_move(&mut self, delta: i32) {
        let len = self.completion.items.len();
        if !self.completion.open || len == 0 {
            return;
        }
        let current = self.completion.selected.min(len - 1) as i32;
        let next = (current + delta).rem_euclid(len as i32) as usize;
        self.completion.selected = next;
    }

    /// Open prompt-history suggestions (composer Up on an empty draft).
    pub fn open_history_completions(&mut self) {
        if self.prompt_history.is_empty() {
            return;
        }
        let items = self
            .prompt_history
            .iter()
            .rev()
            .map(|entry| CompletionItem {
                text: entry.clone(),
                display: entry.clone(),
                meta: "history".to_owned(),
                kind: None,
            })
            .collect();
        self.completion = ComposerCompletion {
            open: true,
            trigger: Some(CompletionTrigger::History),
            query: String::new(),
            items,
            selected: 0,
            replace_from: None,
            loading: false,
            error: None,
            token_start: 0,
            token_end: cursor_byte_boundary(&self.draft.text, self.draft.focus),
        };
    }

    fn replace_draft_range(&mut self, start: usize, end: usize, replacement: &str) {
        let text_len = self.draft.text.len();
        let mut start = start.min(text_len);
        while start > 0 && !self.draft.text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = end.min(text_len);
        while end > 0 && !self.draft.text.is_char_boundary(end) {
            end -= 1;
        }
        let end = end.max(start);
        self.draft.set_selection(start, end);
        self.draft.insert(replacement);
        let new_cursor = start + replacement.len();
        self.draft
            .set_caret(cursor_byte_boundary(&self.draft.text, new_cursor));
    }

    /// Replace the active completion token with the selected item.
    pub fn completion_accept_selected(&mut self) -> bool {
        if !self.completion.open {
            return false;
        }
        let Some(item) = self.completion.items.get(self.completion.selected).cloned() else {
            return false;
        };
        let trigger = self.completion.trigger;
        let query = self.completion.query.clone();
        let start = self.completion.token_start;
        let end = self.completion.token_end;
        let replace_from = self.completion.replace_from;
        match trigger {
            Some(CompletionTrigger::Slash) => {
                let replacement = if let Some(column) = replace_from.filter(|column| *column > 1) {
                    let prefix_len = query
                        .char_indices()
                        .nth(column)
                        .map(|(index, _)| index)
                        .unwrap_or(query.len());
                    format!("{}{}", &query[..prefix_len], item.text)
                } else if query.starts_with('/') && !item.text.starts_with('/') {
                    format!("/{}", item.text)
                } else {
                    item.text.clone()
                };
                self.replace_draft_range(start, end, &replacement);
            }
            Some(CompletionTrigger::At) => {
                let replacement = if query.starts_with('@') && !item.text.starts_with('@') {
                    format!("@{}", item.text)
                } else {
                    item.text.clone()
                };
                self.replace_draft_range(start, end, &replacement);
            }
            Some(CompletionTrigger::History) => {
                let len = self.draft.text.len();
                self.replace_draft_range(0, len, &item.text);
            }
            None => return false,
        }
        self.close_completions();
        true
    }

    fn fetch_command_catalog(&mut self) {
        if self.demo {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let generation = self.connect_gen;
        let runtime = self.runtime_session.clone();
        let params = commands_catalog_params(runtime.as_deref());
        let _ = rune::task::spawn("hermes commands catalog", move || {
            let result = client
                .request("commands.catalog", params)
                .and_then(|value| parse_value::<CommandsCatalogResult>(value, "commands.catalog"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                match result {
                    Ok(catalog) => {
                        s.command_catalog = Some(catalog);
                        s.command_catalog_supported = Some(true);
                        if s.completion.open
                            && s.completion.trigger == Some(CompletionTrigger::Slash)
                            && s.completion.query == "/"
                            && let Some(catalog) = &s.command_catalog
                        {
                            s.completion.items = catalog
                                .entries()
                                .into_iter()
                                .map(|entry| CompletionItem {
                                    text: entry.text.clone(),
                                    display: entry.text,
                                    meta: entry.meta,
                                    kind: entry.kind,
                                })
                                .collect();
                            s.completion.replace_from = Some(1);
                            s.completion.loading = false;
                        }
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.command_catalog_supported = Some(false);
                    }
                    Err(_) => {}
                }
                tx.instant();
            });
        });
    }

    fn fetch_prompt_history(&mut self) {
        if self.demo {
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes prompt history", move || {
            let result = client
                .request("prompt.history.list", prompt_history_list_params())
                .and_then(|value| {
                    parse_value::<PromptHistoryListResult>(value, "prompt.history.list")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                if let Ok(history) = result {
                    s.prompt_history = history
                        .entries
                        .into_iter()
                        .filter(|entry| !entry.trim().is_empty())
                        .take(64)
                        .collect();
                }
                tx.instant();
            });
        });
    }

    fn split_slash_command(command: &str) -> (&str, Option<&str>) {
        let trimmed = command.trim();
        let without_slash = trimmed.strip_prefix('/').unwrap_or(trimmed);
        let mut parts = without_slash.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("").trim();
        let arg = parts.next().map(str::trim).filter(|arg| !arg.is_empty());
        (name, arg)
    }

    /// Run a slash command. Client-owned desktop commands (`/help`, `/undo`, `/retry`, `/branch`,
    /// `/compact`, `/rename`, `/archive`, `/delete`) execute locally before any gateway RPC:
    /// upstream Hermes gateway `slash.exec` refuses many of them for local sessions (`/branch`,
    /// `/compact` (/compress), `/undo`, `/retry` are refused per the gateway command-parity
    /// table) or runs a terminal-only handler with different semantics (`/help`). All other
    /// commands go to gateway `slash.exec`, then `command.dispatch` on older gateways.
    fn run_slash_command(&mut self, command: &str) {
        if self.demo {
            self.handle_slash_command(command);
            return;
        }
        if self.try_handle_local_slash_command(command) {
            return;
        }
        let (Some(runtime), Some(client), Some(handle)) = (
            self.runtime_session.clone(),
            self.client.clone(),
            self.handle.clone(),
        ) else {
            if self.phase == Phase::Ready {
                self.error = Some(
                    "Gateway commands need an active conversation; open or start a chat first."
                        .to_owned(),
                );
            }
            return;
        };
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        let command = command.to_owned();
        let retry_command = command.clone();
        self.slash_expected_draft = self.draft.text.clone();
        self.note = Some(format!("Running {}…", clip(&command, 48)));
        let _ = rune::task::spawn("hermes slash command", move || {
            let result = run_gateway_slash_command(&client, &runtime, &command);
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.history_seq != view_seq {
                    return;
                }
                match result {
                    Ok(result) => {
                        s.note = None;
                        s.error = None;
                        s.apply_slash_result(result);
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.note = None;
                        s.error = Some(format!(
                            "This gateway does not support the `{}` command.",
                            retry_command
                        ));
                    }
                    Err(error)
                        if error.gateway_refusal() == Some("unsupported_command")
                            && s.is_local_slash_command(&retry_command) =>
                    {
                        s.note = None;
                        s.handle_slash_command(&retry_command);
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!("Command failed: {}", friendly_error(&error)));
                        if s.draft.text.is_empty() {
                            s.draft = TextEdit::new(retry_command);
                            let end = s.draft.text.len();
                            s.draft.set_caret(end);
                        }
                    }
                }
                tx.instant();
            });
        });
    }

    /// Run a client-owned slash command locally and report whether it was handled. The
    /// local-first decision is shared with `run_slash_command` and covered by state tests.
    fn try_handle_local_slash_command(&mut self, command: &str) -> bool {
        if !self.is_local_slash_command(command) {
            return false;
        }
        self.handle_slash_command(command);
        true
    }

    fn is_local_slash_command(&self, command: &str) -> bool {
        let (name, _) = Self::split_slash_command(command);
        matches!(
            name.to_ascii_lowercase().as_str(),
            "help"
                | "undo"
                | "retry"
                | "branch"
                | "fork"
                | "compact"
                | "compress"
                | "rename"
                | "title"
                | "new"
                | "reset"
                | "archive"
                | "delete"
        )
    }

    fn slash_draft_available(&self) -> bool {
        self.draft.text.trim().is_empty() || self.draft.text == self.slash_expected_draft
    }

    fn prefill_slash_message(&mut self, message: String, note: &str) -> bool {
        if !self.slash_draft_available() {
            self.note =
                Some("Command result was not applied because the composer changed.".to_owned());
            return false;
        }
        self.draft = TextEdit::new(message);
        let end = self.draft.text.len();
        self.draft.set_caret(end);
        self.note = Some(note.to_owned());
        true
    }

    fn show_slash_output(&mut self, result: &SlashExecResult) {
        let non_empty = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let primary = non_empty(&result.display)
            .or_else(|| non_empty(&result.output))
            .or_else(|| non_empty(&result.notice));
        if let Some(text) = primary {
            self.timeline.push_notice(text);
        }
        if let Some(warning) = non_empty(&result.warning) {
            self.timeline.push_notice(format!("Warning: {warning}"));
        }
        if let Some(notice) = non_empty(&result.notice) {
            if result.display.is_none() && result.output.is_none() {
                // `notice` was already chosen as primary above; nothing more to add.
            } else {
                self.timeline.push_notice(notice);
            }
        }
        if let Some(status) = non_empty(&result.status)
            && result.display.is_none()
            && result.output.is_none()
            && result.notice.is_none()
        {
            self.note = Some(format!("Command status: {status}"));
        }
    }

    /// Map one structured `slash.exec` / `command.dispatch` directive into UI state.
    fn apply_slash_result(&mut self, result: SlashExecResult) {
        let kind = result
            .kind
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let message = result
            .message
            .clone()
            .map(|message| message.trim().to_owned())
            .filter(|message| !message.is_empty());
        match kind.as_str() {
            "send" => {
                if let Some(message) = message {
                    if !self.slash_draft_available() {
                        self.note = Some(
                            "Command result was not sent because the composer changed.".to_owned(),
                        );
                        return;
                    }
                    if self.busy {
                        self.draft = TextEdit::new(message);
                        if self.can_queue() {
                            self.queue_current();
                        } else {
                            self.draft.clear();
                            self.note = Some(
                                "Command result was not sent because the gateway is not ready to queue."
                                    .to_owned(),
                            );
                        }
                    } else {
                        self.draft = TextEdit::new(message);
                        self.send();
                    }
                } else {
                    self.show_slash_output(&result);
                }
            }
            "prefill" | "skill" => {
                if let Some(message) = message {
                    self.prefill_slash_message(
                        message,
                        if kind == "skill" {
                            "Skill ready to send — review and press Enter."
                        } else {
                            "Command prefilled — review and press Enter."
                        },
                    );
                } else {
                    self.show_slash_output(&result);
                }
            }
            "alias" => {
                if let Some(target) = result
                    .target
                    .as_deref()
                    .map(str::trim)
                    .filter(|target| !target.is_empty())
                {
                    if target.starts_with('/') {
                        if !self.slash_draft_available() {
                            self.note = Some(
                                "Alias result was not sent because the composer changed."
                                    .to_owned(),
                            );
                            return;
                        }
                        self.draft = TextEdit::new(target.to_owned());
                        if self.busy {
                            if self.can_queue() {
                                self.queue_current();
                            } else {
                                self.note = Some(
                                    "Alias result was not sent because the gateway is not ready to queue."
                                        .to_owned(),
                                );
                            }
                        } else {
                            self.send();
                        }
                    } else {
                        self.prefill_slash_message(target.to_owned(), "Alias expanded.");
                    }
                } else {
                    self.show_slash_output(&result);
                }
            }
            "exec" | "plugin" => self.show_slash_output(&result),
            _ => self.show_slash_output(&result),
        }
    }

    fn handle_slash_command(&mut self, command: &str) {
        let mut parts = command.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().map(str::trim).filter(|arg| !arg.is_empty());
        match name.as_str() {
            "/help" => {
                self.note = Some(
                    "Commands: /undo · /retry · /branch (/fork) · /compact (/compress) [focus] · /rename (/title) <title> · /new (/reset) · /archive · /delete"
                        .to_owned(),
                );
            }
            "/undo" => self.undo_last_turn(),
            "/retry" => {
                if let Some(index) = self
                    .timeline
                    .entries()
                    .iter()
                    .rposition(|entry| entry.role == hermes_protocol::EntryRole::Assistant)
                {
                    self.regenerate_at(index);
                } else {
                    self.note = Some("Nothing to retry.".to_owned());
                }
            }
            "/branch" | "/fork" => self.branch_current(),
            "/compact" | "/compress" => self.compress_current(arg.map(str::to_owned)),
            "/rename" | "/title" => match arg {
                Some(title) => self.rename_session(title.to_owned()),
                None => self.error = Some("Usage: /rename <title>".to_owned()),
            },
            "/new" | "/reset" => self.new_chat(),
            "/archive" => self.archive_current(),
            "/delete" => self.request_delete_current(),
            _ => {
                self.error = Some(format!("Unknown command `{name}`. Try /help."));
            }
        }
    }

    pub fn can_send(&self) -> bool {
        let has_content = if self.editing.is_some() {
            !self.draft.text.trim().is_empty()
        } else {
            !self.draft.text.trim().is_empty() || !self.attachments.is_empty()
        };
        !self.busy
            && has_content
            && self.attachments_ready()
            && (self.demo || (self.phase == Phase::Ready && self.client.is_some()))
    }

    pub fn can_queue(&self) -> bool {
        self.busy
            && !self.draft.text.trim().is_empty()
            && (self.demo
                || (self.phase == Phase::Ready
                    && self.client.is_some()
                    && self.runtime_session.is_some()))
    }

    pub fn can_steer(&self) -> bool {
        self.can_queue() && (self.demo || self.can_stop)
    }

    /// Resubmit the prompt a failed-turn notice closed (its inline resend action).
    pub fn retry_failed_turn(&mut self, prompt: String) {
        self.draft = TextEdit::new(prompt);
        self.send();
    }

    pub fn send(&mut self) {
        self.close_completions();
        if self.editing.is_some() {
            self.send_edit();
            return;
        }
        let trimmed = self.draft.text.trim().to_owned();
        if !self.busy && trimmed.starts_with('/') && (self.demo || self.phase == Phase::Ready) {
            self.draft.clear();
            self.error = None;
            self.run_slash_command(&trimmed);
            return;
        }
        if !self.can_send() {
            return;
        }
        let prompt = self.draft.text.trim().to_owned();
        let attachment_names: Vec<String> = self
            .attachments
            .iter()
            .map(|attachment| attachment.name.clone())
            .collect();
        let attachment_previews: Vec<String> = self
            .attachments
            .iter()
            .map(|attachment| {
                if attachment.kind == AttachmentKind::Image {
                    attachment.preview_key()
                } else {
                    String::new()
                }
            })
            .collect();
        let uploads = self.upload_attachments();
        let restored_attachments = self.attachments.clone();
        self.draft.clear();
        self.attachments.clear();
        self.error = None;

        if self.demo {
            self.demo_send(&prompt, &attachment_names, &attachment_previews);
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.send_seq += 1;
        let seq = self.send_seq;
        let view_seq = self.history_seq;
        let generation = self.connect_gen;
        let selected = self.selected.clone();
        let runtime = self.runtime_session.clone();
        let is_new_chat = selected.is_none() && runtime.is_none();
        // A new chat may carry an explicit pick or the last model used in this run. Existing
        // conversations are switched through session.mutate instead (choose_model).
        let new_chat_model = if is_new_chat {
            self.pending_model
                .clone()
                .or_else(|| self.preferred_model.clone())
                .filter(|choice| !choice.provider.is_empty() && !choice.model.is_empty())
        } else {
            None
        };
        let new_chat_reasoning = if is_new_chat {
            Some(self.reasoning_effort.trim().to_owned()).filter(|value| !value.is_empty())
        } else {
            None
        };
        let new_chat_service_tier = if is_new_chat {
            Some(if self.fast_mode { "priority" } else { "normal" }.to_owned())
        } else {
            None
        };
        let user_entry = self.timeline.add_user_message_with_attachments(
            &prompt,
            attachment_names,
            attachment_previews,
            Some(unix_now()),
        );
        self.own_prompt_pending = true;
        self.external_turn = false;
        self.external_turn_insert_at = None;
        self.busy = true;
        self.can_stop = false;
        self.pending_approval = None;
        self.clear_clarify_prompts();
        self.note = Some("Starting Hermes…".to_owned());

        let turn = TurnRequest {
            generation,
            seq,
            view_seq,
            selected,
            runtime,
            new_chat_model,
            new_chat_reasoning,
            new_chat_service_tier,
            attachments: uploads,
        };
        let user_entry_for_ui = user_entry.clone();
        let _ = rune::task::spawn("hermes prompt.submit", move || {
            let outcome = submit_turn(&client, &handle, &turn, &prompt);
            let prompt_for_ui = prompt.clone();
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.send_seq != seq || s.history_seq != view_seq {
                    return;
                }
                match outcome {
                    Ok(receipt) => {
                        s.note_generation(receipt.generation);
                        if let Some(admission) = receipt.admission.as_ref() {
                            s.apply_admission_status(admission, Some(&prompt_for_ui));
                        }
                        if let Some(row_id) = receipt.user_row_id {
                            s.timeline
                                .set_entry_row_id(&user_entry_for_ui, Some(row_id));
                        }
                        if s.busy {
                            s.can_stop = true;
                            s.note = None;
                        }
                        // The new session now has a durable row; refresh the sidebar.
                        s.refresh_sessions();
                    }
                    Err(error) => {
                        s.busy = false;
                        s.can_stop = false;
                        s.own_prompt_pending = false;
                        s.note = None;
                        s.timeline.finalize_streaming();
                        s.timeline.mark_entry_failed(&user_entry_for_ui);
                        if s.draft.text.is_empty() {
                            s.draft = TextEdit::new(prompt_for_ui);
                        }
                        if s.attachments.is_empty() {
                            s.attachments = restored_attachments;
                        }
                        s.error = Some(friendly_error(&error));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn queue_current(&mut self) {
        if !self.can_queue() {
            return;
        }
        let text = self.draft.text.trim().to_owned();
        self.draft.clear();
        self.error = None;
        if self.demo {
            self.note = Some(format!(
                "Demo: queued “{}” for the next turn.",
                clip(&text, 60)
            ));
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.draft = TextEdit::new(text);
            return;
        };
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        self.note = Some("Queueing message…".to_owned());
        let params = submit_prompt_params(&runtime, &text, &fresh_id("sub"));
        let _ = rune::task::spawn("hermes queue prompt", move || {
            let result = client
                .request("prompt.submit", params)
                .and_then(|value| parse_value::<PromptSubmitResult>(value, "prompt.submit"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.history_seq != view_seq {
                    return;
                }
                match result {
                    Ok(receipt) => {
                        s.note_generation(receipt.execution_generation);
                        if let Some(admission) = receipt.queued_admission(&text) {
                            s.apply_admission_status(&admission, Some(&text));
                        }
                        s.note = Some("Queued for the next turn.".to_owned());
                        s.error = None;
                    }
                    Err(error) => {
                        if s.draft.text.is_empty() {
                            s.draft = TextEdit::new(text);
                        }
                        s.note = None;
                        s.error = Some(format!(
                            "Could not queue message: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn steer_current(&mut self) {
        if !self.can_steer() {
            return;
        }
        let text = self.draft.text.trim().to_owned();
        self.draft.clear();
        self.error = None;
        if self.demo {
            self.note = Some(format!(
                "Demo: steered the running turn with “{}”.",
                clip(&text, 60)
            ));
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.draft = TextEdit::new(text);
            return;
        };
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        let text_for_ui = text.clone();
        self.note = Some("Steering the running turn…".to_owned());
        let _ = rune::task::spawn("hermes steer turn", move || {
            let outcome =
                (|| -> Result<(bool, Option<i64>, Option<AdmissionStatus>), ProtocolError> {
                    let value = client.request("session.steer", steer_params(&runtime, &text))?;
                    let correction: SessionCorrectionResult = parse_value(value, "session.steer")?;
                    if matches!(correction.status.as_str(), "queued" | "redirected") {
                        return Ok((true, None, None));
                    }
                    // `rejected` means the agent cannot take a live steer (or is idle): queue the
                    // same text as the next normal prompt.
                    let value = client.request(
                        "prompt.submit",
                        submit_prompt_params(&runtime, &text, &fresh_id("sub")),
                    )?;
                    let receipt: PromptSubmitResult = parse_value(value, "prompt.submit")?;
                    let admission = receipt.queued_admission(&text);
                    Ok((false, receipt.execution_generation, admission))
                })();
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.history_seq != view_seq {
                    return;
                }
                match outcome {
                    Ok((steered, generation, admission)) => {
                        s.note_generation(generation);
                        if let Some(admission) = admission.as_ref() {
                            s.apply_admission_status(admission, Some(&text_for_ui));
                        }
                        s.note = Some(if steered {
                            "Steered the running turn.".to_owned()
                        } else {
                            "Queued for the next turn.".to_owned()
                        });
                        s.error = None;
                    }
                    Err(error) => {
                        if s.draft.text.is_empty() {
                            s.draft = TextEdit::new(text);
                        }
                        s.note = None;
                        s.error = Some(format!(
                            "Could not steer the turn: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn begin_edit(&mut self, index: usize) {
        if self.busy {
            return;
        }
        let entries = self.timeline.entries();
        let last_user = self.timeline.last_editable_prompt_index();
        if last_user != Some(index) {
            return;
        }
        let Some(entry) = entries.get(index).cloned() else {
            return;
        };
        if entry.role != hermes_protocol::EntryRole::User {
            return;
        }
        self.attachments.clear();
        self.draft = TextEdit::new(entry.text.clone());
        self.editing = Some(EditingMessage {
            entry_id: entry.id,
            row_id: entry.row_id,
        });
        self.error = None;
        self.note = Some("Editing message — Send replaces this turn.".to_owned());
    }

    pub fn cancel_edit(&mut self) {
        self.editing = None;
        self.draft.clear();
        self.note = None;
    }

    pub fn regenerate_at(&mut self, index: usize) {
        if self.busy {
            return;
        }
        let entries = self.timeline.entries().to_vec();
        let Some(entry) = entries.get(index) else {
            return;
        };
        if entry.role != hermes_protocol::EntryRole::Assistant {
            return;
        }
        let Some(last_user) = self.timeline.last_editable_prompt_index() else {
            return;
        };
        if index < last_user {
            return;
        }
        let user = entries[last_user].clone();
        self.start_rewrite(last_user, user.row_id, user.text, false);
    }

    fn send_edit(&mut self) {
        let Some(editing) = self.editing.clone() else {
            return;
        };
        let text = self.draft.text.trim().to_owned();
        if text.is_empty() || self.busy {
            return;
        }
        let Some(index) = self
            .timeline
            .entries()
            .iter()
            .position(|entry| entry.id == editing.entry_id)
        else {
            self.cancel_edit();
            return;
        };
        self.start_rewrite(index, editing.row_id, text, true);
    }

    fn start_rewrite(
        &mut self,
        target_index: usize,
        row_id: Option<i64>,
        text: String,
        from_edit: bool,
    ) {
        if self.busy {
            return;
        }
        if self.demo {
            self.timeline.truncate_from(target_index);
            self.reset_transcript_render_window();
            self.stream_reveal.clear();
            self.image_viewer = None;
            self.diagram_viewer = None;
            self.timeline.add_user_message(&text, Some(unix_now()));
            self.demo_reply(&text);
            self.editing = None;
            self.draft.clear();
            self.error = None;
            self.note = Some("Demo: turn rewritten locally.".to_owned());
            return;
        }
        let Some(row_id) = row_id else {
            self.error = Some(
                "This message has no durable row id yet; reopen the conversation and try again."
                    .to_owned(),
            );
            return;
        };
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.send_seq += 1;
        let seq = self.send_seq;
        let view_seq = self.history_seq;
        let connect_gen = self.connect_gen;
        let selected = self.selected.clone();
        let runtime = self.runtime_session.clone();
        let revision = self.session_revision;
        let execution_generation = self.execution_generation;
        self.busy = true;
        self.can_stop = false;
        self.note = Some(
            if from_edit {
                "Resending edited message…"
            } else {
                "Regenerating response…"
            }
            .to_owned(),
        );
        let request = RewriteRequest {
            connect_gen,
            seq,
            view_seq,
            selected,
            runtime,
            revision,
            execution_generation,
            row_id,
            target_index,
            text: text.clone(),
        };
        let _ = rune::task::spawn("hermes rewrite turn", move || {
            let outcome = rewrite_turn_blocking(&client, &handle, &request);
            let final_text = request.text.clone();
            handle.update(move |s, tx| {
                if s.connect_gen != connect_gen || s.send_seq != seq || s.history_seq != view_seq {
                    return;
                }
                match outcome {
                    Ok(outcome) => {
                        s.session_revision = Some(outcome.revision);
                        s.note_generation(outcome.generation);
                        if let Some(user_row_id) = outcome.user_row_id
                            && let Some(entry) = s
                                .timeline
                                .entries()
                                .iter()
                                .rposition(|entry| entry.role == hermes_protocol::EntryRole::User)
                                .and_then(|index| s.timeline.entries().get(index).cloned())
                        {
                            s.timeline.set_entry_row_id(&entry.id, Some(user_row_id));
                        }
                        if s.busy {
                            s.can_stop = true;
                            s.note = None;
                        }
                        s.editing = None;
                        s.draft.clear();
                        s.error = None;
                        s.refresh_sessions();
                    }
                    Err(error) => {
                        s.busy = false;
                        s.can_stop = false;
                        s.own_prompt_pending = false;
                        s.note = None;
                        s.timeline.finalize_streaming();
                        if from_edit && s.draft.text.is_empty() {
                            s.draft = TextEdit::new(final_text);
                        }
                        s.error = Some(friendly_error(&error));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Stop the admitted turn. Disabled until `prompt.submit` has acknowledged admission.
    pub fn stop(&mut self) {
        if self.demo {
            if self.busy {
                self.busy = false;
                self.can_stop = false;
                self.own_prompt_pending = false;
                self.timeline.finalize_streaming();
                self.note = Some("Stopped.".to_owned());
            }
            return;
        }
        if !self.can_stop {
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            return;
        };
        self.can_stop = false;
        self.own_prompt_pending = false;
        self.note = Some("Stopping…".to_owned());
        let generation = self.connect_gen;
        let view_seq = self.history_seq;
        let params = interrupt_params(&runtime, self.execution_generation);
        let _ = rune::task::spawn("hermes session.interrupt", move || {
            let result = client.request("session.interrupt", params);
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.history_seq != view_seq {
                    return;
                }
                match result {
                    Ok(_) => {
                        s.busy = false;
                        s.can_stop = false;
                        s.note = Some("Stopped.".to_owned());
                        s.pending_approval = None;
                        s.clear_clarify_prompts();
                        s.timeline.finalize_streaming();
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!("Stop failed: {}", friendly_error(&error)));
                    }
                }
                tx.instant();
            });
        });
    }

    fn reset_queue_state(&mut self) {
        self.queued_admissions.clear();
        self.queue_held = false;
        self.queue_fence = None;
        self.queue_edit = None;
        self.retired_admission_ids.clear();
    }

    pub fn visible_queued_admissions(&self) -> Vec<&QueuedAdmission> {
        self.queued_admissions
            .iter()
            .filter(|entry| entry.is_visible_in_queue())
            .collect()
    }

    pub fn queued_admission(&self, admission_id: &str) -> Option<&QueuedAdmission> {
        self.queued_admissions
            .iter()
            .find(|entry| entry.admission_id == admission_id)
    }

    /// Merge one admission update (receipt, cancel/replace/resolve result) into the active queue.
    /// Status only moves forward (`queued` < `started` < `unknown` < `terminal`); a terminal or
    /// non-pending update retires the row.
    fn apply_admission_status(&mut self, status: &AdmissionStatus, fallback_text: Option<&str>) {
        self.apply_admission_status_gated(status, fallback_text, true);
    }

    fn apply_admission_status_gated(
        &mut self,
        status: &AdmissionStatus,
        fallback_text: Option<&str>,
        reject_stale_receipts: bool,
    ) {
        let id = status.admission_id.trim();
        if id.is_empty() {
            return;
        }
        if !status.is_pending() {
            self.retired_admission_ids.insert(id.to_owned());
            self.queued_admissions
                .retain(|entry| entry.admission_id != id);
            if self
                .queue_edit
                .as_ref()
                .is_some_and(|edit| edit.admission_id == id)
            {
                self.queue_edit = None;
            }
            return;
        }
        let existing = self
            .queued_admissions
            .iter()
            .any(|entry| entry.admission_id == id);
        if !existing && reject_stale_receipts {
            if self.retired_admission_ids.contains(id) {
                return;
            }
            if let Some(fence) = &self.queue_fence
                && let Some(sequence) = status.sequence
                && sequence <= fence.sequence
            {
                return;
            }
        }
        let mut incoming = match QueuedAdmission::from_status(status) {
            Some(entry) => entry,
            None => return,
        };
        if incoming.text.is_empty()
            && let Some(text) = fallback_text
        {
            incoming.text = text.trim().to_owned();
        }
        if let Some(existing) = self
            .queued_admissions
            .iter_mut()
            .find(|entry| entry.admission_id == id)
        {
            if incoming.text.is_empty() {
                incoming.text = existing.text.clone();
            }
            if incoming.controls.is_empty() {
                incoming.controls = existing.controls.clone();
            }
            if queue_status_rank(&existing.status) > queue_status_rank(&incoming.status) {
                // A delayed receipt must not regress a stronger observed state (or its generation).
                incoming.status = existing.status.clone();
                incoming.execution_generation = existing.execution_generation;
            } else if incoming.execution_generation.is_none() {
                incoming.execution_generation = existing.execution_generation;
            }
            if incoming.input_id.is_empty() {
                incoming.input_id = existing.input_id.clone();
            }
            if incoming.sequence.is_none() {
                incoming.sequence = existing.sequence;
            }
            if incoming.detached_hold.is_none() {
                incoming.detached_hold = existing.detached_hold.clone();
            }
            *existing = incoming;
        } else {
            self.retired_admission_ids.remove(id);
            self.queued_admissions.push(incoming);
        }
    }

    /// Reconcile a complete pending snapshot from `session.resume` or `session.info`/`updated`.
    /// `fence` orders snapshots; an older sequence within the same epoch is ignored. Rows absent
    /// from a newer snapshot have left the owner's pending set. Status never regresses.
    fn apply_pending_admissions(
        &mut self,
        rows: &[AdmissionStatus],
        fence: Option<QueueFence>,
        queue_held: Option<bool>,
    ) {
        if let (Some(current), Some(incoming)) = (&self.queue_fence, &fence)
            && current.epoch == incoming.epoch
            && incoming.sequence < current.sequence
        {
            return;
        }
        if let Some(fence) = fence {
            self.queue_fence = Some(fence);
        }
        if let Some(held) = queue_held {
            self.queue_held = held;
        }
        let mut next: Vec<QueuedAdmission> = Vec::new();
        for row in rows {
            let Some(mut incoming) = QueuedAdmission::from_status(row) else {
                continue;
            };
            if next
                .iter()
                .any(|entry| entry.admission_id == incoming.admission_id)
            {
                continue;
            }
            if let Some(existing) = self
                .queued_admissions
                .iter()
                .find(|entry| entry.admission_id == incoming.admission_id)
            {
                if incoming.text.is_empty() {
                    incoming.text = existing.text.clone();
                }
                if incoming.controls.is_empty() {
                    incoming.controls = existing.controls.clone();
                }
                if incoming.execution_generation.is_none() {
                    incoming.execution_generation = existing.execution_generation;
                }
                if incoming.input_id.is_empty() {
                    incoming.input_id = existing.input_id.clone();
                }
                if incoming.sequence.is_none() {
                    incoming.sequence = existing.sequence;
                }
                if queue_status_rank(&existing.status) > queue_status_rank(&incoming.status) {
                    incoming.status = existing.status.clone();
                    if existing.execution_generation.is_some() {
                        incoming.execution_generation = existing.execution_generation;
                    }
                }
            }
            next.push(incoming);
        }
        if let Some(edit) = &self.queue_edit
            && !next
                .iter()
                .any(|entry| entry.admission_id == edit.admission_id)
        {
            self.queue_edit = None;
        }
        for entry in &self.queued_admissions {
            if !next
                .iter()
                .any(|row| row.admission_id == entry.admission_id)
            {
                self.retired_admission_ids
                    .insert(entry.admission_id.clone());
            }
        }
        for entry in &next {
            self.retired_admission_ids.remove(&entry.admission_id);
        }
        self.queued_admissions = next;
    }

    fn apply_partial_pending_admissions(
        &mut self,
        rows: &[AdmissionStatus],
        fence: Option<QueueFence>,
        queue_held: Option<bool>,
    ) {
        if let (Some(current), Some(incoming)) = (&self.queue_fence, &fence)
            && current.epoch == incoming.epoch
            && incoming.sequence < current.sequence
        {
            return;
        }
        if let Some(fence) = fence {
            self.queue_fence = Some(fence);
        }
        if let Some(held) = queue_held {
            self.queue_held = held;
        }
        for row in rows {
            self.apply_admission_status_gated(row, None, false);
        }
    }

    /// Start editing one still-queued admission. The stable `submission_id` is minted once and
    /// reused across retries so `prompt.replace_queued` is idempotent.
    pub fn begin_queue_edit(&mut self, admission_id: &str) {
        let Some(entry) = self.queued_admission(admission_id).cloned() else {
            return;
        };
        if !entry.can_replace() {
            self.error =
                Some("This queued message can no longer be edited on the gateway.".to_owned());
            return;
        }
        self.queue_edit = Some(QueueEditState {
            admission_id: entry.admission_id.clone(),
            submission_id: fresh_id("sub-edit"),
            original_text: entry.text.clone(),
            draft: TextEdit::new(entry.text),
        });
        self.note =
            Some("Editing queued message — Save moves it to the back of the queue.".to_owned());
        self.error = None;
    }

    pub fn cancel_queue_edit(&mut self) {
        if self.queue_edit.take().is_some() {
            self.note = None;
            self.error = None;
        }
    }

    /// Save the queued edit with `prompt.replace_queued`: the gateway cancels the old admission
    /// and admits the edited text at the back of the FIFO in one write. On failure the editor and
    /// words stay put for a retry with the same `submission_id`.
    pub fn save_queue_edit(&mut self) {
        let Some(edit) = self.queue_edit.clone() else {
            return;
        };
        let text = edit.draft.text.trim().to_owned();
        if text.is_empty() {
            self.error = Some("Queued message cannot be empty.".to_owned());
            return;
        }
        if text == edit.original_text.trim() {
            self.queue_edit = None;
            self.note = Some("Queued message unchanged.".to_owned());
            self.error = None;
            return;
        }
        if self.demo {
            if let Some(entry) = self
                .queued_admissions
                .iter_mut()
                .find(|entry| entry.admission_id == edit.admission_id)
            {
                entry.text = text;
            }
            self.queue_edit = None;
            self.note = Some("Demo: queued message updated.".to_owned());
            self.error = None;
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.error = Some("Not connected to an active session.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let admission_id = edit.admission_id.clone();
        let submission_id = edit.submission_id.clone();
        let params = prompt_replace_queued_params(&runtime, &admission_id, &submission_id, &text);
        self.note = Some("Updating queued message…".to_owned());
        self.error = None;
        let _ = rune::task::spawn("hermes prompt.replace_queued", move || {
            let result = client
                .request("prompt.replace_queued", params)
                .and_then(|value| parse_value::<AdmissionStatus>(value, "prompt.replace_queued"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                s.apply_queue_edit_outcome(&admission_id, &submission_id, &text, result);
                tx.instant();
            });
        });
    }

    fn apply_queue_edit_outcome(
        &mut self,
        admission_id: &str,
        submission_id: &str,
        text: &str,
        result: Result<AdmissionStatus, ProtocolError>,
    ) {
        match result {
            Ok(mut status) => {
                let old_controls = self
                    .queued_admission(admission_id)
                    .map(|entry| entry.controls.clone())
                    .unwrap_or_default();
                self.retired_admission_ids.insert(admission_id.to_owned());
                self.queued_admissions
                    .retain(|entry| entry.admission_id != admission_id);
                if status.is_pending() {
                    if status.text.trim().is_empty() && status.user.trim().is_empty() {
                        status.text = text.to_owned();
                    }
                    if status.controls.is_empty() {
                        status.controls = old_controls;
                    }
                    self.apply_admission_status(&status, Some(text));
                }
                if self
                    .queue_edit
                    .as_ref()
                    .is_some_and(|current| current.submission_id == submission_id)
                {
                    self.queue_edit = None;
                }
                self.note = Some("Queued message updated.".to_owned());
                self.error = None;
            }
            Err(error) => {
                self.note = None;
                self.error = Some(format!(
                    "Could not update queued message: {}",
                    friendly_error(&error)
                ));
            }
        }
    }

    /// Remove one queued admission: `prompt.cancel` for a queued row, `prompt.resolve_unknown`
    /// for a turn lost across an owner restart (fenced by its stored execution generation).
    pub fn delete_queued_admission(&mut self, admission_id: &str) {
        let Some(entry) = self.queued_admission(admission_id).cloned() else {
            return;
        };
        if entry.is_unknown() {
            self.resolve_unknown_admission(admission_id);
        } else if entry.status == "queued" {
            self.cancel_queued_admission(admission_id);
        }
    }

    pub fn resolve_unknown_admission(&mut self, admission_id: &str) {
        let Some(entry) = self.queued_admission(admission_id).cloned() else {
            return;
        };
        let Some(execution_generation) = entry.execution_generation else {
            self.error = Some(
                "That lost turn has no execution generation; reopen the conversation before discarding it."
                    .to_owned(),
            );
            return;
        };
        if self.demo {
            self.remove_local_queued_admission(admission_id);
            self.note = Some(
                "Demo: lost turn acknowledged; later queued messages can continue.".to_owned(),
            );
            self.error = None;
            return;
        }
        self.run_queue_removal(
            "prompt.resolve_unknown",
            admission_id,
            Some(execution_generation),
            true,
        );
    }

    pub fn cancel_queued_admission(&mut self, admission_id: &str) {
        if self.demo {
            self.remove_local_queued_admission(admission_id);
            self.note = Some("Demo: queued message removed.".to_owned());
            self.error = None;
            return;
        }
        self.run_queue_removal("prompt.cancel", admission_id, None, false);
    }

    fn remove_local_queued_admission(&mut self, admission_id: &str) {
        self.retired_admission_ids.insert(admission_id.to_owned());
        self.queued_admissions
            .retain(|entry| entry.admission_id != admission_id);
        if self
            .queue_edit
            .as_ref()
            .is_some_and(|edit| edit.admission_id == admission_id)
        {
            self.queue_edit = None;
        }
    }

    fn run_queue_removal(
        &mut self,
        method: &'static str,
        admission_id: &str,
        execution_generation: Option<i64>,
        lost_unknown: bool,
    ) {
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.error = Some("Not connected to an active session.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let params = if let Some(execution_generation) = execution_generation {
            prompt_resolve_unknown_params(&runtime, admission_id, execution_generation)
        } else {
            prompt_cancel_params(&runtime, admission_id)
        };
        let admission_id = admission_id.to_owned();
        self.note = Some(
            if lost_unknown {
                "Acknowledging lost turn…"
            } else {
                "Removing queued message…"
            }
            .to_owned(),
        );
        self.error = None;
        let _ = rune::task::spawn("hermes queue removal", move || {
            let result = client
                .request(method, params)
                .and_then(|value| parse_value::<AdmissionStatus>(value, method));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(status) => {
                        s.retired_admission_ids.insert(admission_id.clone());
                        s.queued_admissions
                            .retain(|entry| entry.admission_id != admission_id);
                        for input_id in &status.terminal_input_ids {
                            s.queued_admissions.retain(|entry| {
                                entry.input_id.is_empty() || entry.input_id != *input_id
                            });
                        }
                        if s.queue_edit
                            .as_ref()
                            .is_some_and(|edit| edit.admission_id == admission_id)
                        {
                            s.queue_edit = None;
                        }
                        s.note = Some(
                            if lost_unknown {
                                "Lost turn discarded; later queued messages can continue."
                            } else {
                                "Queued message removed."
                            }
                            .to_owned(),
                        );
                        s.error = None;
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!(
                            "Could not remove queued message: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Copy a queued/lost admission's words back into the composer so the user can review or
    /// resend them without losing the text.
    pub fn recover_queued_admission_text(&mut self, admission_id: &str) {
        let Some(entry) = self.queued_admission(admission_id).cloned() else {
            return;
        };
        if entry.text.trim().is_empty() {
            self.error = Some("That queued message has no text to recover.".to_owned());
            return;
        }
        self.draft = TextEdit::new(entry.text);
        let end = self.draft.text.len();
        self.draft.set_caret(end);
        self.error = None;
        self.note =
            Some("Queued message copied back to the composer — review before sending.".to_owned());
    }

    /// Release queued input a Stop held (`prompt.resume_queue`).
    pub fn resume_queued_prompts(&mut self) {
        if !self.queue_held {
            return;
        }
        if self.demo {
            self.queue_held = false;
            self.note = Some("Demo: queued messages resumed.".to_owned());
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.error = Some("Not connected to an active session.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let params = prompt_resume_queue_params(&runtime);
        self.note = Some("Resuming queued messages…".to_owned());
        self.error = None;
        let _ = rune::task::spawn("hermes prompt.resume_queue", move || {
            let result = client.request("prompt.resume_queue", params).map(|_| ());
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        s.queue_held = false;
                        s.note = Some("Queued messages resumed.".to_owned());
                        s.error = None;
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!(
                            "Could not resume queued messages: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Check a detached worker hold again (`prompt.recheck_detached_hold`). Never discards or
    /// retries the held input; the owner's fanout publishes any state change.
    pub fn recheck_detached_hold(&mut self, admission_id: &str) {
        let Some(entry) = self.queued_admission(admission_id).cloned() else {
            return;
        };
        let Some(execution_generation) = entry.execution_generation else {
            self.error = Some(
                "That held turn has no execution generation; reopen the conversation before checking it."
                    .to_owned(),
            );
            return;
        };
        if self.demo {
            self.note = Some("Demo: held turn check: alive.".to_owned());
            self.error = None;
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.error = Some("Not connected to an active session.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let params =
            prompt_recheck_detached_hold_params(&runtime, admission_id, execution_generation);
        self.note = Some("Checking held turn…".to_owned());
        self.error = None;
        let _ = rune::task::spawn("hermes prompt.recheck_detached_hold", move || {
            let result = client
                .request("prompt.recheck_detached_hold", params)
                .and_then(|value| {
                    parse_value::<PromptRecheckDetachedHoldResult>(
                        value,
                        "prompt.recheck_detached_hold",
                    )
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(result) => {
                        s.note = Some(
                            match result.status.as_str() {
                                "alive" => "The held turn is still alive; wait for it to report.",
                                "dead" => {
                                    "The held turn is no longer running; discard it to resume the queue."
                                }
                                _ => "Could not verify the held turn yet; check again shortly.",
                            }
                            .to_owned(),
                        );
                        s.error = None;
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!(
                            "Could not check held turn: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Ask the owner for one admission's current receipt (`prompt.receipt`) and reconcile it:
    /// terminal removes the row, `steer_evidence` is reported, pending statuses move forward only.
    pub fn refresh_queue_admission(&mut self, admission_id: &str) {
        let Some(entry) = self.queued_admission(admission_id).cloned() else {
            return;
        };
        if self.demo {
            self.note = Some(format!(
                "Demo: receipt for queued message is still {}.",
                entry.status
            ));
            self.error = None;
            return;
        }
        let (Some(client), Some(handle), Some(runtime)) = (
            self.client.clone(),
            self.handle.clone(),
            self.runtime_session.clone(),
        ) else {
            self.error = Some("Not connected to an active session.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let params = prompt_receipt_params(&runtime, admission_id, None);
        let admission_id = admission_id.to_owned();
        let fallback_text = entry.text.clone();
        self.error = None;
        let _ = rune::task::spawn("hermes prompt.receipt", move || {
            let result = client
                .request("prompt.receipt", params)
                .and_then(|value| parse_value::<PromptReceiptResult>(value, "prompt.receipt"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(mut receipt) => {
                        if receipt.admission.admission_id.trim().is_empty() {
                            receipt.admission.admission_id = admission_id.clone();
                        }
                        let terminal = !receipt.admission.is_pending();
                        s.apply_admission_status(&receipt.admission, Some(&fallback_text));
                        if let Some(evidence) = receipt.steer_evidence.as_deref() {
                            s.note = Some(format!(
                                "Queued steer evidence: {evidence} ({}).",
                                if terminal { "settled" } else { "still pending" }
                            ));
                        } else if terminal {
                            let outcome = receipt.admission.outcome.as_deref().unwrap_or("settled");
                            s.note = Some(format!("Queued message settled ({outcome})."));
                        } else {
                            s.note = Some(format!(
                                "Queued message is still {}.",
                                receipt.admission.status.trim()
                            ));
                        }
                        s.error = None;
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!(
                            "Could not refresh queued message: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    fn reset_session_insights(&mut self) {
        self.session_usage = None;
        self.session_stats = None;
        self.session_account_usage = None;
        self.session_context = None;
        self.session_insights_loading = false;
        self.session_insights_error = None;
        self.session_insights_seq = self.session_insights_seq.wrapping_add(1);
        self.subagents = None;
        self.subagent_tail = None;
        self.subagent_error = None;
        self.subagent_steer_drafts.clear();
        self.session_control = None;
        self.session_control_error = None;
        self.rollbacks = None;
        self.confirm_rollback = None;
        self.confirm_control = None;
        self.rollback_restore = None;
        self.rollback_diff = None;
        self.rollback_session_diff = None;
        self.rollback_error = None;
        self.workspace_move = None;
    }

    fn session_action_context(&self) -> Option<(GatewayClient, AppHandle<State>, String)> {
        let runtime = self.runtime_session.clone()?;
        let client = self.client.clone()?;
        let handle = self.handle.clone()?;
        Some((client, handle, runtime))
    }

    /// Refresh the right-sidebar session insights: `session.usage`, `session.stats`,
    /// `session.account_usage`, `session.context_breakdown`, `subagent.list`,
    /// `session.control.read` and `rollback.list`. Each section degrades independently; missing
    /// methods on older gateways are ignored while real errors are reported.
    pub fn refresh_session_insights(&mut self) {
        if self.demo {
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.session_insights_error =
                Some("Open a connected conversation to load session insights.".to_owned());
            return;
        };
        self.session_insights_seq = self.session_insights_seq.wrapping_add(1);
        let seq = self.session_insights_seq;
        let generation = self.connect_gen;
        self.session_insights_loading = true;
        self.session_insights_error = None;
        self.subagent_error = None;
        self.session_control_error = None;
        self.rollback_error = None;
        let _ = rune::task::spawn("hermes session insights", move || {
            fn section<T: DeserializeOwned>(
                client: &GatewayClient,
                method: &'static str,
                params: Value,
                errors: &mut Vec<String>,
            ) -> Option<T> {
                match client
                    .request(method, params)
                    .and_then(|value| parse_value::<T>(value, method))
                {
                    Ok(value) => Some(value),
                    Err(error) if error.is_method_not_found() => None,
                    Err(error) => {
                        errors.push(format!("{method}: {}", friendly_error(&error)));
                        None
                    }
                }
            }
            let mut errors = Vec::new();
            let usage = section::<SessionUsageResult>(
                &client,
                "session.usage",
                session_usage_params(&runtime),
                &mut errors,
            );
            let stats = section::<SessionStats>(
                &client,
                "session.stats",
                session_stats_params(&runtime),
                &mut errors,
            );
            let account = section::<SessionAccountUsage>(
                &client,
                "session.account_usage",
                session_account_usage_params(&runtime),
                &mut errors,
            );
            let context = section::<ContextBreakdownResult>(
                &client,
                "session.context_breakdown",
                session_context_breakdown_params(&runtime),
                &mut errors,
            );
            let mut subagent_errors = Vec::new();
            let subagents = section::<SubagentListResult>(
                &client,
                "subagent.list",
                subagent_list_params(&runtime),
                &mut subagent_errors,
            );
            let mut control_errors = Vec::new();
            let control = section::<SessionControlReadResult>(
                &client,
                "session.control.read",
                session_control_read_params(&runtime),
                &mut control_errors,
            );
            let mut rollback_errors = Vec::new();
            let rollbacks = section::<RollbackListResult>(
                &client,
                "rollback.list",
                rollback_list_params(&runtime, None, None),
                &mut rollback_errors,
            );
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.session_insights_seq != seq {
                    return;
                }
                s.session_insights_loading = false;
                if let Some(usage) = usage {
                    s.session_usage = Some(usage);
                }
                if let Some(stats) = stats {
                    s.session_stats = Some(stats);
                }
                if let Some(account) = account {
                    s.session_account_usage = Some(account);
                }
                if let Some(context) = context {
                    s.session_context = Some(context);
                }
                if let Some(subagents) = subagents {
                    s.subagents = Some(subagents);
                }
                s.subagent_error =
                    (!subagent_errors.is_empty()).then(|| subagent_errors.join("\n"));
                if let Some(control) = control {
                    s.session_control = Some(control.control);
                }
                s.session_control_error =
                    (!control_errors.is_empty()).then(|| control_errors.join("\n"));
                if let Some(rollbacks) = rollbacks {
                    s.rollbacks = Some(rollbacks);
                }
                s.rollback_error =
                    (!rollback_errors.is_empty()).then(|| rollback_errors.join("\n"));
                s.session_insights_error = (!errors.is_empty()).then(|| errors.join("\n"));
                tx.instant();
            });
        });
    }

    pub fn refresh_subagents(&mut self) {
        if self.demo {
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.subagent_error =
                Some("Open a connected conversation to list subagents.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        self.subagent_error = None;
        let _ = rune::task::spawn("hermes subagent.list", move || {
            let result = client
                .request("subagent.list", subagent_list_params(&runtime))
                .and_then(|value| parse_value::<SubagentListResult>(value, "subagent.list"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(list) => {
                        s.subagents = Some(list);
                        s.subagent_error = None;
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.subagents = None;
                        s.subagent_error = None;
                    }
                    Err(error) => {
                        s.subagent_error = Some(format!(
                            "Could not load subagents: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn load_subagent_tail(&mut self, subagent_id: &str) {
        if subagent_id.trim().is_empty() {
            return;
        }
        if self.demo {
            self.note = Some("Demo: no live subagent transcript in demo mode.".to_owned());
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.subagent_error =
                Some("Open a connected conversation to inspect a subagent.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let id = subagent_id.to_owned();
        let request_id = id.clone();
        self.subagent_error = None;
        let _ = rune::task::spawn("hermes subagent.tail", move || {
            let result = client
                .request("subagent.tail", subagent_tail_params(&runtime, &request_id))
                .and_then(|value| parse_value::<SubagentTailResult>(value, "subagent.tail"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(mut tail) => {
                        if tail.subagent_id.trim().is_empty() {
                            tail.subagent_id = id.clone();
                        }
                        s.subagent_tail = Some(tail);
                        s.subagent_error = None;
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.subagent_tail = None;
                        s.subagent_error =
                            Some("This gateway does not support subagent transcripts.".to_owned());
                    }
                    Err(error) => {
                        s.subagent_error = Some(format!(
                            "Could not load subagent transcript: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn subagent_steer_draft(&self, subagent_id: &str) -> Option<&TextEdit> {
        self.subagent_steer_drafts.get(subagent_id)
    }

    pub fn subagent_steer_draft_mut(&mut self, subagent_id: &str) -> &mut TextEdit {
        self.subagent_steer_drafts
            .entry(subagent_id.to_owned())
            .or_insert_with(|| TextEdit::new(""))
    }

    /// Submit the per-subagent steer draft from the sidebar input.
    pub fn submit_subagent_steer(&mut self, subagent_id: &str) {
        let text = self
            .subagent_steer_drafts
            .get(subagent_id)
            .map(|draft| draft.text.clone())
            .unwrap_or_default();
        self.steer_subagent(subagent_id, &text);
        if self.subagent_error.is_none()
            && let Some(draft) = self.subagent_steer_drafts.get_mut(subagent_id)
        {
            draft.clear();
        }
    }

    pub fn steer_subagent(&mut self, subagent_id: &str, text: &str) {
        let text = text.trim();
        if subagent_id.trim().is_empty() || text.is_empty() {
            self.subagent_error = Some("Type a steer message for the subagent first.".to_owned());
            return;
        }
        if self.demo {
            self.note = Some(format!(
                "Demo: steer queued for {} — {}",
                subagent_id,
                clip(text, 60)
            ));
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.subagent_error =
                Some("Open a connected conversation to steer a subagent.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let id = subagent_id.to_owned();
        let params = subagent_steer_params(&runtime, &id, text);
        self.subagent_error = None;
        let _ = rune::task::spawn("hermes subagent.steer", move || {
            let result = client
                .request("subagent.steer", params)
                .and_then(|value| parse_value::<SubagentSteerResult>(value, "subagent.steer"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(steer) => {
                        s.note = Some(if steer.status == "queued" {
                            "Steer message queued for the subagent.".to_owned()
                        } else {
                            "The subagent could not take that steer.".to_owned()
                        });
                        s.subagent_error = None;
                    }
                    Err(error) => {
                        s.subagent_error = Some(format!(
                            "Could not steer subagent: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn interrupt_subagent(&mut self, subagent_id: &str) {
        if subagent_id.trim().is_empty() {
            return;
        }
        if self.demo {
            self.note = Some(format!("Demo: interrupted subagent {subagent_id}."));
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.subagent_error =
                Some("Open a connected conversation to interrupt a subagent.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let id = subagent_id.to_owned();
        let params = subagent_interrupt_params(&runtime, &id);
        self.subagent_error = None;
        let _ = rune::task::spawn("hermes subagent.interrupt", move || {
            let result = client
                .request("subagent.interrupt", params)
                .and_then(|value| {
                    parse_value::<SubagentInterruptResult>(value, "subagent.interrupt")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(interrupt) => {
                        s.note = Some(if interrupt.found {
                            "Subagent interrupted.".to_owned()
                        } else {
                            "Subagent had already finished.".to_owned()
                        });
                        s.subagent_error = None;
                        s.refresh_subagents();
                    }
                    Err(error) => {
                        s.subagent_error = Some(format!(
                            "Could not interrupt subagent: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn refresh_rollbacks(&mut self) {
        if self.demo {
            self.note = Some("Demo: no repository checkpoints in demo mode.".to_owned());
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.rollback_error =
                Some("Open a connected conversation to list checkpoints.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        self.rollback_error = None;
        let _ = rune::task::spawn("hermes rollback.list", move || {
            let result = client
                .request("rollback.list", rollback_list_params(&runtime, None, None))
                .and_then(|value| parse_value::<RollbackListResult>(value, "rollback.list"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(rollbacks) => {
                        s.rollbacks = Some(rollbacks);
                        s.rollback_error = None;
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.rollbacks = None;
                        s.rollback_error = None;
                    }
                    Err(error) => {
                        s.rollback_error = Some(format!(
                            "Could not load checkpoints: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Stage a checkpoint restore and show a confirmation card; no RPC is sent until
    /// [`Self::confirm_rollback_restore`] runs.
    pub fn request_rollback_restore(&mut self, checkpoint: RollbackCheckpoint) {
        if checkpoint.hash.trim().is_empty() {
            self.rollback_error = Some("Choose a checkpoint hash to restore.".to_owned());
            return;
        }
        self.rollback_error = None;
        self.confirm_control = None;
        self.confirm_rollback = Some(checkpoint);
    }

    pub fn cancel_rollback_restore(&mut self) {
        self.confirm_rollback = None;
    }

    pub fn confirm_rollback_restore(&mut self) {
        let Some(checkpoint) = self.confirm_rollback.take() else {
            return;
        };
        self.restore_rollback(&checkpoint.hash, None, None);
    }

    /// Run a session control action from the UI, requesting confirmation first for actions
    /// that irreversibly discard gateway state.
    pub fn request_session_control_action(&mut self, action: &str, args: Option<Value>) {
        let action = action.trim();
        if action.is_empty() {
            return;
        }
        if matches!(action, "goal.clear" | "loop.stop" | "heartbeat.clear") {
            self.session_control_error = None;
            self.confirm_rollback = None;
            self.confirm_control = Some(action.to_owned());
            return;
        }
        self.run_session_control_action(action, args);
    }

    pub fn cancel_session_control_action(&mut self) {
        self.confirm_control = None;
    }

    pub fn confirm_session_control_action(&mut self) {
        let Some(action) = self.confirm_control.take() else {
            return;
        };
        self.run_session_control_action(&action, None);
    }

    /// Close any open rollback/control confirmation without performing its action.
    /// Returns true when a confirmation was dismissed.
    pub fn dismiss_confirmations(&mut self) -> bool {
        let rollback = self.confirm_rollback.take().is_some();
        let control = self.confirm_control.take().is_some();
        let branch = self.pending_branch_message.take().is_some();
        rollback || control || branch
    }

    pub fn restore_rollback(&mut self, hash: &str, file_path: Option<&str>, all: Option<bool>) {
        if hash.trim().is_empty() {
            self.rollback_error = Some("Choose a checkpoint hash to restore.".to_owned());
            return;
        }
        if self.demo {
            self.note = Some(format!("Demo: restored checkpoint {hash}."));
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.rollback_error =
                Some("Open a connected conversation to restore a checkpoint.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let hash = hash.trim().to_owned();
        let params = rollback_restore_params(&runtime, &hash, file_path, all);
        let file_path_owned = file_path.map(str::to_owned);
        self.rollback_error = None;
        let _ = rune::task::spawn("hermes rollback.restore", move || {
            let result = client
                .request("rollback.restore", params)
                .and_then(|value| parse_value::<RollbackRestoreResult>(value, "rollback.restore"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                s.apply_rollback_restore_outcome(&hash, file_path_owned.as_deref(), result);
                tx.instant();
            });
        });
    }

    fn apply_rollback_restore_outcome(
        &mut self,
        hash: &str,
        file_path: Option<&str>,
        result: Result<RollbackRestoreResult, ProtocolError>,
    ) {
        match result {
            Ok(restore) => {
                let history_removed = restore.history_removed.unwrap_or(0);
                if restore.success {
                    self.note = Some(format!(
                        "Restored {} checkpoint {}.",
                        if file_path.is_some() {
                            "file from"
                        } else {
                            "workspace to"
                        },
                        restore.restored_to.as_deref().unwrap_or(hash)
                    ));
                    self.rollback_error = None;
                    self.rollback_restore = Some(restore);
                    self.rollback_refresh_after_resume = history_removed > 0;
                    self.refresh_rollbacks();
                    if history_removed > 0 {
                        self.resume_active_session();
                    }
                } else {
                    self.rollback_error = Some(format!(
                        "Could not restore checkpoint: {}",
                        restore
                            .error
                            .clone()
                            .or_else(|| restore.reason.clone())
                            .unwrap_or_else(|| "unknown reason".to_owned())
                    ));
                    self.rollback_restore = Some(restore);
                }
            }
            Err(error) => {
                self.rollback_error = Some(format!(
                    "Could not restore checkpoint: {}",
                    friendly_error(&error)
                ));
            }
        }
    }

    pub fn preview_rollback_diff(&mut self, hash: &str) {
        if hash.trim().is_empty() {
            self.rollback_error = Some("Choose a checkpoint hash to diff.".to_owned());
            return;
        }
        if self.demo {
            self.note = Some(format!("Demo: diff for checkpoint {hash}."));
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.rollback_error =
                Some("Open a connected conversation to diff a checkpoint.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let hash = hash.trim().to_owned();
        let params = rollback_diff_params(&runtime, &hash);
        self.rollback_error = None;
        let _ = rune::task::spawn("hermes rollback.diff", move || {
            let result = client
                .request("rollback.diff", params)
                .and_then(|value| parse_value::<RollbackDiffResult>(value, "rollback.diff"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(diff) => {
                        s.rollback_diff = Some(diff);
                        s.rollback_error = None;
                    }
                    Err(error) => {
                        s.rollback_error = Some(format!(
                            "Could not diff checkpoint: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn refresh_rollback_session_diff(&mut self) {
        if self.demo {
            self.note = Some("Demo: no workspace diff in demo mode.".to_owned());
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.rollback_error =
                Some("Open a connected conversation to show the session diff.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        self.rollback_error = None;
        let _ = rune::task::spawn("hermes rollback.session_diff", move || {
            let result = client
                .request(
                    "rollback.session_diff",
                    rollback_session_diff_params(&runtime),
                )
                .and_then(|value| {
                    parse_value::<RollbackSessionDiffResult>(value, "rollback.session_diff")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(diff) => {
                        s.rollback_session_diff = Some(diff);
                        s.rollback_error = None;
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.rollback_session_diff = None;
                        s.rollback_error = None;
                    }
                    Err(error) => {
                        s.rollback_error = Some(format!(
                            "Could not load session diff: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn move_session_workspace(&mut self, cwd: &str) {
        let cwd = cwd.trim();
        if cwd.is_empty() {
            self.error = Some("Enter a workspace directory first.".to_owned());
            return;
        }
        if self.demo {
            self.note = Some(format!("Demo: workspace moved to {cwd}."));
            return;
        }
        let Some(session_key) = self.selected.clone() else {
            self.error = Some("Select a stored conversation to move its workspace.".to_owned());
            return;
        };
        let Some((client, handle, _runtime)) = self.session_action_context() else {
            self.error = Some("Not connected to an active session.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let params = session_workspace_move_params(&session_key, cwd);
        self.note = Some("Moving session workspace…".to_owned());
        self.error = None;
        let _ = rune::task::spawn("hermes session.workspace.move", move || {
            let result = client
                .request("session.workspace.move", params)
                .and_then(|value| {
                    parse_value::<SessionWorkspaceMoveResult>(value, "session.workspace.move")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.selected.as_deref() != Some(session_key.as_str())
                {
                    return;
                }
                match result {
                    Ok(moved) => {
                        s.note = Some(format!("Workspace moved to {}.", moved.cwd));
                        s.error = None;
                        s.workspace_move = Some(moved);
                    }
                    Err(error) => {
                        s.note = None;
                        s.error = Some(format!(
                            "Could not move workspace: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn refresh_session_control(&mut self) {
        if self.demo {
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.session_control_error =
                Some("Open a connected conversation to read session controls.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        self.session_control_error = None;
        let _ = rune::task::spawn("hermes session.control.read", move || {
            let result = client
                .request(
                    "session.control.read",
                    session_control_read_params(&runtime),
                )
                .and_then(|value| {
                    parse_value::<SessionControlReadResult>(value, "session.control.read")
                });
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(read) => {
                        s.session_control = Some(read.control);
                        s.session_control_error = None;
                    }
                    Err(error) if error.is_method_not_found() => {
                        s.session_control = None;
                        s.session_control_error = None;
                    }
                    Err(error) => {
                        s.session_control_error = Some(format!(
                            "Could not read session controls: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    /// Run one allowlisted `session.control` action (`goal.pause`, `loop.resume`, `subgoal.add`, ...).
    /// `args` is the optional typed object (`session_control_args` helper); the returned snapshot
    /// replaces the local one and envelope text is surfaced as the note.
    pub fn run_session_control_action(&mut self, action: &str, args: Option<Value>) {
        let action = action.trim();
        if action.is_empty() {
            return;
        }
        if self.demo {
            let args = args.unwrap_or(Value::Null);
            if args.is_null() {
                self.note = Some(format!("Demo: control action {action}."));
            } else {
                self.note = Some(format!("Demo: control action {action} {}.", args));
            }
            return;
        }
        let Some((client, handle, runtime)) = self.session_action_context() else {
            self.session_control_error =
                Some("Open a connected conversation to change session controls.".to_owned());
            return;
        };
        let generation = self.connect_gen;
        let action_owned = action.to_owned();
        let params = session_control_params(&runtime, &action_owned, args);
        self.session_control_error = None;
        self.note = Some(format!("Running session control {action_owned}…"));
        let _ = rune::task::spawn("hermes session.control", move || {
            let result = client
                .request("session.control", params)
                .and_then(|value| parse_value::<SessionControlResult>(value, "session.control"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.runtime_session.as_deref() != Some(runtime.as_str())
                {
                    return;
                }
                match result {
                    Ok(result) => {
                        s.session_control = Some(result.control);
                        s.session_control_error = None;
                        let message = result
                            .dispatch
                            .display
                            .clone()
                            .filter(|text| !text.trim().is_empty())
                            .or_else(|| {
                                result
                                    .dispatch
                                    .output
                                    .clone()
                                    .filter(|text| !text.trim().is_empty())
                            })
                            .or_else(|| {
                                result
                                    .dispatch
                                    .message
                                    .clone()
                                    .filter(|text| !text.trim().is_empty())
                            })
                            .or_else(|| {
                                result
                                    .dispatch
                                    .notice
                                    .clone()
                                    .filter(|text| !text.trim().is_empty())
                            });
                        s.note =
                            Some(message.unwrap_or_else(|| {
                                format!("Session control {action_owned} applied.")
                            }));
                    }
                    Err(error) => {
                        s.note = None;
                        s.session_control_error = Some(format!(
                            "Session control {action_owned} failed: {}",
                            friendly_error(&error)
                        ));
                    }
                }
                tx.instant();
            });
        });
    }

    pub fn toggle_approval_job(&mut self, index: i64) {
        if let Some(pending) = self.pending_approval.as_mut() {
            pending.toggle_job(index);
            self.error = None;
        }
    }

    /// Enter/leave the inline command editor on the approval card.
    pub fn toggle_approval_command_edit(&mut self) {
        if self.approval_command_draft.is_some() {
            self.approval_command_draft = None;
            return;
        }
        let Some(pending) = self.pending_approval.as_ref() else {
            return;
        };
        let command = pending.request.command.trim();
        if command.is_empty() {
            return;
        }
        self.approval_command_draft = Some(TextEdit::new(command));
    }

    pub fn cancel_approval_command_edit(&mut self) {
        self.approval_command_draft = None;
    }

    /// Pick a structured option on the open server-request card (`setup_beat` options, theme
    /// accent/layout pickers).
    pub fn select_server_request_option(&mut self, option_id: &str) {
        let Some(pending) = self.pending_server_request.as_ref() else {
            return;
        };
        if pending
            .card
            .options
            .iter()
            .any(|option| option.id == option_id)
        {
            self.server_request_choice = Some(option_id.to_owned());
            self.error = None;
        }
    }

    /// Send the generic server-request card's current input (or skip/decline it) back over the
    /// connection that emitted the request.
    pub fn submit_server_request(&mut self) {
        self.answer_server_request(false);
    }

    /// Skip/decline the open generic server-request card with its documented cancel shape.
    pub fn skip_server_request(&mut self) {
        self.answer_server_request(true);
    }

    fn answer_server_request(&mut self, cancelled: bool) {
        if self.server_request_submitting {
            return;
        }
        let Some(pending) = self.pending_server_request.as_ref() else {
            return;
        };
        let method = pending.method.clone();
        let id = pending.id.clone();
        let answer = pending.card.answer(
            &self.server_request_draft.text,
            self.server_request_choice.as_deref(),
            cancelled,
        );
        if self.demo {
            self.pending_server_request = None;
            self.server_request_choice = None;
            self.advance_server_request_queue();
            self.note = Some(format!(
                "Demo: {} server request `{}` (nothing was sent).",
                if cancelled { "skipped" } else { "answered" },
                method
            ));
            return;
        }
        let Some(client) = self.client.clone() else {
            self.note =
                Some("Not connected; the server request card and draft are preserved.".to_owned());
            return;
        };
        let Some(handle) = self.handle.clone() else {
            return;
        };
        let connection_generation = self.connect_gen;
        self.server_request_submitting = true;
        let method_for_ui = method.clone();
        let id_for_ui = id.clone();
        let spawned = rune::task::spawn("hermes server request response", move || {
            let result = client.respond(id, answer);
            handle.update(move |s, tx| {
                if s.connect_gen != connection_generation {
                    return;
                }
                s.finish_server_request_answer(&id_for_ui, &method_for_ui, result);
                tx.instant();
            });
        });
        if spawned.is_err() {
            self.server_request_submitting = false;
            self.note = Some(
                "Could not start the server-request response task; the card and draft are preserved."
                    .to_owned(),
            );
        }
    }

    fn finish_server_request_answer(
        &mut self,
        id: &Value,
        method: &str,
        result: Result<(), ProtocolError>,
    ) {
        self.server_request_submitting = false;
        match result {
            Ok(()) => {
                self.note = None;
                self.error = None;
                if self
                    .pending_server_request
                    .as_ref()
                    .is_some_and(|pending| &pending.id == id)
                {
                    self.pending_server_request = None;
                    self.advance_server_request_queue();
                }
            }
            Err(error) => {
                // Keep the card and exact draft (including secure mode) so the retry sends the
                // same answer; only the error is surfaced.
                self.note = Some(
                    "Server request answer was not delivered — the card and draft are preserved; retry."
                        .to_owned(),
                );
                self.error = Some(format!(
                    "Server request `{method}` answer was not delivered: {}",
                    friendly_error(&error)
                ));
            }
        }
    }

    fn advance_server_request_queue(&mut self) {
        self.server_request_choice = None;
        if let Some(next) = self.queued_server_requests.pop_front() {
            self.server_request_draft = if next.card.secret {
                TextEdit::new("").secure()
            } else {
                TextEdit::new("")
            };
            self.pending_server_request = Some(next);
        } else {
            self.pending_server_request = None;
            self.server_request_draft = TextEdit::new("");
        }
    }

    /// Route one supported server request into the open card or the queue, keeping order and
    /// replacing any existing entry with the same request id. Requests scoped to a different
    /// session than the active one are never shown or queued.
    fn enqueue_server_request(&mut self, pending: PendingServerRequest) {
        let active = self.runtime_session.clone();
        if pending.session_id.is_some() && pending.session_id != active {
            return;
        }
        if let Some(active) = active.as_deref() {
            self.queued_server_requests.retain(|queued| {
                queued.session_id.is_none() || queued.session_id.as_deref() == Some(active)
            });
            if self.pending_server_request.as_ref().is_some_and(|open| {
                open.session_id
                    .as_deref()
                    .is_some_and(|session| session != active)
            }) {
                self.pending_server_request = None;
                self.server_request_draft = TextEdit::new("");
            }
        }
        if let Some(open) = self.pending_server_request.as_mut()
            && open.id == pending.id
        {
            if self.server_request_submitting {
                self.note = Some("Ignored a duplicate of the in-flight server request.".to_owned());
                return;
            }
            let secret_changed = open.card.secret != pending.card.secret;
            *open = pending;
            if secret_changed {
                self.server_request_draft = if open.card.secret {
                    TextEdit::new("").secure()
                } else {
                    TextEdit::new("")
                };
            }
            self.note = Some("Replaced a duplicate open server request.".to_owned());
            return;
        }
        if let Some(index) = self
            .queued_server_requests
            .iter()
            .position(|queued| queued.id == pending.id)
        {
            self.queued_server_requests[index] = pending;
            self.note = Some("Replaced a duplicate queued server request.".to_owned());
            return;
        }
        if self.pending_server_request.is_some()
            || self.pending_approval.is_some()
            || self.pending_clarify.is_some()
        {
            self.queued_server_requests.push_back(pending);
            self.note = Some("Queued a server request behind the open card.".to_owned());
        } else {
            self.server_request_draft = if pending.card.secret {
                TextEdit::new("").secure()
            } else {
                TextEdit::new("")
            };
            self.server_request_choice = None;
            self.pending_server_request = Some(pending);
            self.note = None;
        }
    }

    /// Reconcile server-request cards with the unanswered `open_requests` from a resumed
    /// snapshot. Snapshot order is authoritative; duplicates and requests for other sessions
    /// are dropped, and the open draft survives when the same card stays first.
    fn restore_open_server_requests(&mut self, requests: Vec<OpenRequestEntry>) {
        let previous_pending = self.pending_server_request.take();
        let previous_id = previous_pending.as_ref().map(|pending| pending.id.clone());
        let previous_secret = previous_pending.as_ref().map(|pending| pending.card.secret);
        let previous_draft = std::mem::replace(&mut self.server_request_draft, TextEdit::new(""));
        let _previous_choice = self.server_request_choice.take();
        let mut previous: Vec<PendingServerRequest> = previous_pending
            .into_iter()
            .chain(self.queued_server_requests.drain(..))
            .collect();
        let mut restored: Vec<PendingServerRequest> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for entry in requests {
            let id = entry.id.trim().to_owned();
            let method = entry.method.trim().to_owned();
            if id.is_empty()
                || method.is_empty()
                || matches!(method.as_str(), "approval" | "clarify")
                || !is_supported_server_request(&method)
            {
                continue;
            }
            let key = id.clone();
            if seen.contains(&key) {
                continue;
            }
            let scoped_to = entry
                .params
                .get("session_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|session| !session.is_empty());
            if let Some(session) = scoped_to
                && self.runtime_session.as_deref() != Some(session)
            {
                self.decline_server_request(
                    Value::String(id),
                    "server request is not for the active session",
                );
                self.note = Some(
                    "Declined a re-delivered server request for a session that is not active."
                        .to_owned(),
                );
                continue;
            }
            seen.push(key);
            let existing = previous
                .iter()
                .position(|pending| pending.id == Value::String(id.clone()))
                .map(|index| previous.remove(index));
            let pending = match existing {
                Some(existing) if existing.method == method => existing,
                _ => PendingServerRequest::new(Value::String(id), method, &entry.params),
            };
            restored.push(pending);
        }
        self.server_request_submitting = false;
        if restored.is_empty() {
            self.pending_server_request = None;
            self.server_request_draft = TextEdit::new("");
            return;
        }
        let first = restored.remove(0);
        let keep_draft =
            previous_id.as_ref() == Some(&first.id) && previous_secret == Some(first.card.secret);
        self.server_request_draft = if keep_draft {
            previous_draft
        } else if first.card.secret {
            TextEdit::new("").secure()
        } else {
            TextEdit::new("")
        };
        self.pending_server_request = Some(first);
        self.queued_server_requests = restored.into();
    }

    pub fn respond_approval(&mut self, choice: &str) {
        let Some(pending) = self.pending_approval.take() else {
            return;
        };
        let include = match pending.include_for_choice(choice) {
            Ok(include) => include,
            Err(message) => {
                self.pending_approval = Some(pending);
                self.error = Some(message.to_owned());
                return;
            }
        };
        if self.demo || matches!(pending.reply, ApprovalReply::Demo) {
            self.approval_command_draft = None;
            let suffix = include
                .as_deref()
                .filter(|indices| !indices.is_empty())
                .map(|indices| {
                    format!(
                        " (jobs {})",
                        indices
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })
                .unwrap_or_default();
            self.note = Some(format!(
                "Demo: answered `{choice}`{suffix} (nothing was sent)."
            ));
            return;
        }
        let Some(client) = self.client.clone() else {
            self.pending_approval = Some(pending);
            return;
        };
        let Some(handle) = self.handle.clone() else {
            self.pending_approval = Some(pending);
            return;
        };
        let connection_generation = self.connect_gen;
        let choice = choice.to_owned();
        match pending.reply.clone() {
            ApprovalReply::ServerRequest(server_id) => {
                let answer = approval_server_answer(&choice, include.as_deref(), None);
                let spawned = rune::task::spawn("hermes approval response", move || {
                    let result = client.respond(server_id, answer);
                    handle.update(move |s, tx| {
                        if s.connect_gen != connection_generation {
                            return;
                        }
                        match result {
                            Ok(()) => {
                                s.note = None;
                                s.error = None;
                            }
                            Err(error) => {
                                s.error = Some(format!(
                                    "Approval answer was not delivered: {}",
                                    friendly_error(&error)
                                ));
                            }
                        }
                        tx.instant();
                    });
                });
                if spawned.is_ok() {
                    self.approval_command_draft = None;
                } else {
                    self.pending_approval = Some(pending);
                }
            }
            ApprovalReply::Canonical {
                prompt_id,
                execution_generation,
            } => {
                let Some(runtime) = self.runtime_session.clone() else {
                    self.pending_approval = Some(pending);
                    return;
                };
                let params = approval_respond_params_with_include(
                    &runtime,
                    execution_generation,
                    &prompt_id,
                    &choice,
                    include.as_deref(),
                );
                let spawned = rune::task::spawn("hermes approval.respond", move || {
                    let result = client.request("approval.respond", params);
                    handle.update(move |s, tx| {
                        if s.connect_gen != connection_generation {
                            return;
                        }
                        match result {
                            Ok(_) => {
                                s.note = None;
                                s.error = None;
                            }
                            Err(error) => {
                                s.error = Some(format!(
                                    "Approval answer was not delivered: {}",
                                    friendly_error(&error)
                                ));
                            }
                        }
                        tx.instant();
                    });
                });
                if spawned.is_ok() {
                    self.approval_command_draft = None;
                } else {
                    self.pending_approval = Some(pending);
                }
            }
            ApprovalReply::Demo => unreachable!("handled above"),
        }
    }

    pub fn clarify_draft(&self, key: &str) -> Option<&TextEdit> {
        self.clarify_drafts.get(key)
    }

    pub fn clarify_draft_mut(&mut self, key: &str) -> &mut TextEdit {
        self.clarify_drafts
            .entry(key.to_owned())
            .or_insert_with(|| TextEdit::new(""))
    }

    /// Pick or toggle a choice on the open clarify card. Single-select replaces the answer;
    /// multi-select toggles membership. Choosing a choice clears any typed override.
    pub fn clarify_select_choice(&mut self, qid: &str, choice: &str) {
        let Some(pending) = self.pending_clarify.as_mut() else {
            return;
        };
        let Some(question) = pending
            .questions
            .iter()
            .find(|question| question.qid == qid)
            .cloned()
        else {
            return;
        };
        let draft_key = pending.draft_key(qid);
        pending.error = None;
        if question.allows_multiple() {
            let selected = pending.selections.entry(qid.to_owned()).or_default();
            if let Some(position) = selected.iter().position(|value| value == choice) {
                selected.remove(position);
            } else {
                selected.push(choice.to_owned());
            }
            pending.answers.remove(qid);
        } else {
            if pending
                .answers
                .get(qid)
                .is_some_and(|existing| existing == choice)
            {
                pending.answers.remove(qid);
            } else {
                pending.answers.insert(qid.to_owned(), choice.to_owned());
            }
            pending.selections.remove(qid);
        }
        self.clarify_drafts.remove(&draft_key);
    }

    pub fn submit_clarify(&mut self) {
        self.answer_clarify(false);
    }

    pub fn skip_clarify(&mut self) {
        self.answer_clarify(true);
    }

    fn clarify_answer_for(&self, pending: &PendingClarify, qid: &str) -> Option<String> {
        if let Some(draft) = self.clarify_drafts.get(&pending.draft_key(qid)) {
            let text = draft.text.trim();
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
        let question = pending
            .questions
            .iter()
            .find(|question| question.qid == qid)?;
        if question.allows_multiple() {
            let selected = pending
                .selections
                .get(qid)
                .filter(|selected| !selected.is_empty())?;
            return Some(serde_json::to_string(selected).unwrap_or_default());
        }
        pending
            .answers
            .get(qid)
            .map(|answer| answer.trim())
            .filter(|answer| !answer.is_empty())
            .map(str::to_owned)
    }

    fn record_clarify_answer(
        &mut self,
        pending: &PendingClarify,
        answers: &[(String, Option<String>)],
        skipped: bool,
    ) {
        if skipped && answers.iter().all(|(_, answer)| answer.is_none()) {
            let questions = pending
                .questions
                .iter()
                .map(|question| question.question.clone())
                .collect::<Vec<_>>()
                .join(" / ");
            self.timeline
                .push_notice(format!("Clarify skipped: {questions}"));
            return;
        }
        let lines: Vec<String> = pending
            .questions
            .iter()
            .map(|question| {
                let answer = answers
                    .iter()
                    .find(|(qid, _)| qid == &question.qid)
                    .and_then(|(_, answer)| answer.clone());
                match answer {
                    Some(answer) => format!("{} — {}", question.question, answer),
                    None => format!("{} — skipped", question.question),
                }
            })
            .collect();
        self.timeline
            .push_notice(format!("Clarify: {}", lines.join("; ")));
    }

    fn answer_clarify(&mut self, skip: bool) {
        let Some(pending) = self.pending_clarify.take() else {
            return;
        };
        let answers: Vec<(String, Option<String>)> = pending
            .questions
            .iter()
            .map(|question| {
                let answer = if skip {
                    None
                } else {
                    self.clarify_answer_for(&pending, &question.qid)
                };
                (question.qid.clone(), answer)
            })
            .collect();
        let any_answer = answers.iter().any(|(_, answer)| answer.is_some());
        if !pending.batch && !skip && !any_answer {
            let mut pending = pending;
            pending.error = Some("Choose an option or type an answer first.".to_owned());
            self.pending_clarify = Some(pending);
            return;
        }
        if self.demo || matches!(pending.reply, ClarifyReply::Demo) {
            for question in &pending.questions {
                self.clarify_drafts
                    .remove(&pending.draft_key(&question.qid));
            }
            self.record_clarify_answer(&pending, &answers, skip || !any_answer);
            self.pending_clarify = self.pending_clarifies.pop_front();
            self.note = Some(
                if skip || !any_answer {
                    "Demo: skipped the clarify question (nothing was sent)."
                } else {
                    "Demo: answered the clarify question (nothing was sent)."
                }
                .to_owned(),
            );
            return;
        }
        if let ClarifyReply::ServerRequest { id } = pending.reply.clone() {
            for question in &pending.questions {
                self.clarify_drafts
                    .remove(&pending.draft_key(&question.qid));
            }
            let mut answer_map = serde_json::Map::new();
            for (qid, answer) in &answers {
                answer_map.insert(
                    qid.clone(),
                    answer.clone().map(Value::String).unwrap_or(Value::Null),
                );
            }
            let result = if skip || !any_answer {
                json!({"outcome": "cancelled"})
            } else {
                json!({"answers": answer_map, "outcome": "submitted"})
            };
            self.record_clarify_answer(&pending, &answers, skip || !any_answer);
            self.pending_clarify = self.pending_clarifies.pop_front();
            if self.demo {
                self.note = Some(if skip || !any_answer {
                    "Demo: skipped the clarify question (nothing was sent).".to_owned()
                } else {
                    "Demo: answered the clarify question (nothing was sent).".to_owned()
                });
                return;
            }
            let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
                self.pending_clarify = Some(pending);
                return;
            };
            let connection_generation = self.connect_gen;
            let _ = rune::task::spawn("hermes clarify server request", move || {
                let outcome = client.respond(id, result);
                handle.update(move |s, tx| {
                    if s.connect_gen != connection_generation {
                        return;
                    }
                    match outcome {
                        Ok(()) => {
                            s.note = None;
                            s.error = None;
                        }
                        Err(error) => {
                            s.note = None;
                            s.error = Some(format!(
                                "Clarify answer was not delivered: {}",
                                friendly_error(&error)
                            ));
                        }
                    }
                    tx.instant();
                });
            });
            return;
        }
        let ClarifyReply::Canonical {
            prompt_id,
            execution_generation,
            runtime,
        } = pending.reply.clone()
        else {
            unreachable!("handled demo above");
        };
        if self.runtime_session.as_deref() != Some(runtime.as_str()) {
            self.pending_clarify = Some(pending);
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            self.pending_clarify = Some(pending);
            return;
        };
        let connection_generation = self.connect_gen;
        let selected = self.selected.clone();
        let batch = pending.batch;
        let retry_template = pending.clone();
        let answers_for_task = answers.clone();
        let batch_answers = pending_clarify_locks(&answers, &pending.locked_qids);
        let runtime_for_ui = runtime.clone();
        let selected_for_ui = selected.clone();
        let spawned = rune::task::spawn("hermes clarify answer", move || {
            let mut retry = retry_template;
            let result: Result<(), ProtocolError> = if batch {
                let mut outcome = Ok(());
                for (qid, answer) in &batch_answers {
                    let params = clarify_lock_params(&prompt_id, qid, answer.as_deref());
                    match client.request("clarify.lock", params) {
                        Ok(_) => {
                            retry.locked_qids.insert(qid.clone());
                        }
                        Err(error) => {
                            outcome = Err(error);
                            break;
                        }
                    }
                }
                outcome
            } else if skip {
                client
                    .request(
                        "clarify.respond",
                        clarify_skip_params(&runtime, execution_generation, &prompt_id),
                    )
                    .map(|_| ())
            } else {
                let answer = answers_for_task
                    .first()
                    .and_then(|(_, answer)| answer.clone())
                    .unwrap_or_default();
                client
                    .request(
                        "clarify.respond",
                        clarify_respond_params(&runtime, execution_generation, &prompt_id, &answer),
                    )
                    .map(|_| ())
            };
            let pending = retry;
            handle.update(move |s, tx| {
                s.apply_clarify_answer_outcome(
                    &runtime_for_ui,
                    selected_for_ui.as_deref(),
                    connection_generation,
                    pending,
                    skip,
                    result,
                );
                tx.instant();
            });
        });
        if spawned.is_ok() {
            self.record_clarify_answer(&pending, &answers, skip || !any_answer);
            for question in &pending.questions {
                self.clarify_drafts
                    .remove(&pending.draft_key(&question.qid));
            }
            self.pending_clarify = self.pending_clarifies.pop_front();
        } else {
            self.restore_failed_clarify(pending, "Clarify answer could not start.".to_owned());
        }
    }

    fn apply_clarify_answer_outcome(
        &mut self,
        runtime: &str,
        selected: Option<&str>,
        connection_generation: u64,
        pending: PendingClarify,
        skipped: bool,
        result: Result<(), ProtocolError>,
    ) {
        if self.connect_gen != connection_generation
            || self.runtime_session.as_deref() != Some(runtime)
            || self.selected.as_deref() != selected
        {
            return;
        }
        match result {
            Ok(()) => {
                self.note = Some(
                    if skipped {
                        "Skipped the clarify question."
                    } else {
                        "Answered the clarify question."
                    }
                    .to_owned(),
                );
                self.error = None;
            }
            Err(error) => {
                if self.settled_clarify_ids.contains(&pending.prompt_id) {
                    return;
                }
                let message = format!(
                    "Clarify answer was not delivered: {}",
                    friendly_error(&error)
                );
                self.error = Some(message.clone());
                self.restore_failed_clarify(pending, message);
            }
        }
    }

    fn handle_notice(&mut self, notice: Notice) {
        match notice {
            Notice::Event(event) => self.handle_event(event),
            Notice::ServerRequest { id, method, params } => {
                if method == "approval" {
                    match ApprovalRequest::from_params(&params) {
                        Ok(request) => {
                            let active = self.runtime_session.as_deref();
                            if active != Some(request.session_id.as_str()) {
                                self.decline_server_request(
                                    id,
                                    "approval request is not for the active session",
                                );
                                self.note = Some(
                                    "Declined an approval request for a session that is not active."
                                        .to_owned(),
                                );
                            } else if self.pending_approval.is_some() {
                                self.decline_server_request(id, "another approval is already open");
                                self.note = Some(
                                    "Declined a second approval while one is already awaiting an answer."
                                        .to_owned(),
                                );
                            } else {
                                self.pending_approval = Some(PendingApproval::new(
                                    ApprovalReply::ServerRequest(id),
                                    request,
                                ));
                                self.approval_command_draft = None;
                                self.note = None;
                            }
                        }
                        Err(error) => {
                            self.decline_server_request(id, "approval request was malformed");
                            self.note =
                                Some(format!("Declined a malformed approval request ({error})."));
                        }
                    }
                } else if is_supported_server_request(&method) {
                    let wrong_session = params
                        .get("session_id")
                        .and_then(Value::as_str)
                        .is_some_and(|session| self.runtime_session.as_deref() != Some(session));
                    if wrong_session {
                        self.decline_server_request(
                            id,
                            "server request is not for the active session",
                        );
                        self.note = Some(
                            "Declined a server request for a session that is not active."
                                .to_owned(),
                        );
                    } else if method == "clarify" {
                        self.open_server_request_clarify(id, &params);
                    } else {
                        self.enqueue_server_request(PendingServerRequest::new(id, method, &params));
                    }
                } else {
                    self.decline_server_request(id, "unsupported server request");
                    self.note = Some(format!("Declined unsupported server request `{method}`."));
                }
            }
            Notice::UnsupportedServerRequest { method } => {
                self.note = Some(format!(
                    "Gateway asked for unsupported request `{method}`; the spike declined it."
                ));
            }
            Notice::Closed { reason, .. } => {
                // Keep the section visible; reconnecting reattaches it from a fresh snapshot.
                if let Some(key) = self.connection_key.take() {
                    self.connections.remove(&key);
                }
                self.connection_instance = None;
                self.model_picker_open = false;
                self.model_options_open = false;
                self.model_option_busy = false;
                self.model_search.clear();
                if self.selected.is_some() {
                    self.pending_resume = true;
                }
                self.pending_approval = None;
                self.clear_clarify_prompts_keep_requests();
                self.server_request_submitting = false;
                self.timeline.finalize_streaming();
                let message = format!("Connection lost: {}", clip(&reason, 160));
                self.fail_connect_attempt(true, message);
            }
        }
    }

    /// Route a legacy server→client `clarify` request into the canonical clarify card and answer
    /// it with the contract's `ClarifyResult` shape.
    fn open_server_request_clarify(&mut self, id: Value, params: &Value) {
        let mut prompt = match ClarifyPrompt::from_params(params) {
            Ok(prompt) => prompt,
            Err(error) => {
                self.decline_server_request(id, "malformed clarify request");
                self.note = Some(format!("Declined a malformed clarify request ({error})."));
                return;
            }
        };
        if prompt.prompt_id.trim().is_empty() {
            prompt.prompt_id = match &id {
                Value::String(value) => value.clone(),
                other => other.to_string(),
            };
        }
        let pending = PendingClarify::new(ClarifyReply::ServerRequest { id: id.clone() }, prompt);
        if pending.questions.is_empty() {
            self.decline_server_request(id, "clarify request has no question");
            self.note = Some("Declined a clarify request with no question.".to_owned());
            return;
        }
        if self.pending_clarify.is_none() {
            self.pending_clarify = Some(pending);
            self.note = None;
        } else {
            self.pending_clarifies.push_back(pending);
            self.note = Some("A new clarify question is waiting behind the open one.".to_owned());
        }
    }

    fn decline_server_request(&mut self, id: Value, reason: &str) {
        if let Some(client) = self.client.clone() {
            let message = format!("hermes-rune-spike declined the request: {reason}");
            let _ = rune::task::spawn("hermes decline request", move || {
                let _ = client.respond_error(id, -32000, &message);
            });
        }
    }

    fn note_generation(&mut self, generation: Option<i64>) {
        if let Some(generation) = generation
            && self
                .execution_generation
                .is_none_or(|current| generation > current)
        {
            self.execution_generation = Some(generation);
        }
    }

    pub(crate) fn handle_event(&mut self, event: GatewayEvent) {
        if self.buffering_events {
            if self.buffered_events.len() >= 1024 {
                self.buffered_events.pop_front();
            }
            self.buffered_events.push_back(event);
            return;
        }
        // Watermarks belong to the attached session: an event for another session must not
        // advance (or deduplicate against) the active transcript's replay cursor.
        if let (Some(session_id), Some(active)) =
            (event.session_id.as_deref(), self.runtime_session.as_deref())
            && session_id != active
            && is_transcript_or_prompt_event(&event.kind)
        {
            // Transcript/prompt events from a detached/previous session must never render in
            // the new one; list/title notifications may still refresh the sidebar.
            return;
        }
        let tracks_cursor = match event.session_id.as_deref() {
            Some(session_id) => self.runtime_session.as_deref() == Some(session_id),
            None => true,
        };
        if tracks_cursor {
            if let Some(seq) = event.seq {
                let seq = seq as i64;
                let same_epoch = match (&event.replay_epoch, &self.replay_epoch) {
                    (Some(event_epoch), Some(current)) => event_epoch == current,
                    _ => true,
                };
                if !same_epoch {
                    self.last_event_seq = None;
                    self.replay_epoch = event.replay_epoch.clone();
                }
                if self.last_event_seq.is_some_and(|last| seq <= last) {
                    return;
                }
                self.last_event_seq = Some(seq);
            }
            if let Some(epoch) = &event.replay_epoch
                && self.replay_epoch.as_deref() != Some(epoch.as_str())
            {
                self.replay_epoch = Some(epoch.clone());
            }
        }
        self.handle_event_inner(event);
        if !self.suppress_side_effects {
            self.sync_media();
            if self.replay_gap_pending && !self.applying_replay {
                self.refresh_after_replay_gap();
            }
        }
    }

    fn handle_event_inner(&mut self, event: GatewayEvent) {
        let payload_generation = event
            .payload
            .get("execution_generation")
            .and_then(Value::as_i64);
        let event_generation = event.execution_generation.or(payload_generation);

        match event.kind.as_str() {
            "session.usage" => {
                if event.session_id.as_deref() == self.runtime_session.as_deref()
                    && event.session_id.is_some()
                {
                    let snapshot_payload = event
                        .payload
                        .get("usage")
                        .filter(|usage| usage.is_object())
                        .cloned()
                        .or_else(|| {
                            is_session_usage_snapshot(&event.payload).then(|| event.payload.clone())
                        });
                    if let Some(payload) = snapshot_payload {
                        if let Ok(usage) = serde_json::from_value::<SessionUsageResult>(payload) {
                            self.session_usage = Some(usage);
                        }
                    } else if let Some(existing) = self.session_usage.as_mut()
                        && let Some(fields) = event.payload.as_object()
                    {
                        // Partial metadata frames (for example a cold prompt-cache marker or
                        // compaction notice) carry no full usage counters. Merge their fields
                        // without zeroing the counters/model already shown.
                        if let Some(warm) = fields.get("prompt_cache_warm_until") {
                            existing.prompt_cache_warm_until = warm.as_f64();
                            existing
                                .extra
                                .insert("prompt_cache_warm_until".to_owned(), warm.clone());
                        }
                        for (key, value) in fields {
                            if key != "usage" && key != "prompt_cache_warm_until" {
                                existing.extra.insert(key.clone(), value.clone());
                            }
                        }
                    }
                }
            }
            "approval.request" => {
                self.on_canonical_approval_request(&event, event_generation);
            }
            "approval.settled" => {
                let prompt_id = event.payload.get("prompt_id").and_then(Value::as_str);
                if let (Some(prompt_id), Some(pending)) =
                    (prompt_id, self.pending_approval.as_ref())
                    && matches!(
                        &pending.reply,
                        ApprovalReply::Canonical { prompt_id: open, .. } if open == prompt_id
                    )
                {
                    self.pending_approval = None;
                }
            }
            "clarify.request" => {
                self.on_canonical_clarify_request(&event, event_generation);
            }
            "clarify.settled" => {
                let prompt_id = event.payload.get("prompt_id").and_then(Value::as_str);
                if let Some(prompt_id) = prompt_id {
                    self.settle_clarify(prompt_id);
                }
            }
            "session.info" | "session.updated" => {
                if event.session_id.as_deref() == self.runtime_session.as_deref()
                    && event.session_id.is_some()
                {
                    self.note_generation(event_generation);
                    if let Some(revision) = event.payload.get("revision").and_then(Value::as_i64) {
                        self.session_revision = Some(revision);
                    }
                    let text = |key: &str| {
                        event
                            .payload
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned)
                    };
                    let pending_full = event.payload.get("pending");
                    let pending_partial = event.payload.get("pending_submissions");
                    let queue_held = event.payload.get("queue_held").and_then(Value::as_bool);
                    let queue_fence = event
                        .replay_epoch
                        .as_deref()
                        .map(str::trim)
                        .filter(|epoch| !epoch.is_empty())
                        .zip(event.seq)
                        .map(|(epoch, sequence)| QueueFence {
                            epoch: epoch.to_owned(),
                            sequence: sequence as i64,
                        });
                    let info = SessionInfoLite {
                        model: text("model"),
                        provider: text("provider"),
                        reasoning_effort: text("reasoning_effort").or_else(|| text("effort")),
                        reasoning_effort_wire: text("reasoning_effort_wire"),
                        fast: event.payload.get("fast").and_then(Value::as_bool),
                        service_tier: text("service_tier"),
                        ..SessionInfoLite::default()
                    };
                    if info.model.is_some()
                        || info.provider.is_some()
                        || info.reasoning_effort.is_some()
                        || info.reasoning_effort_wire.is_some()
                        || info.fast.is_some()
                        || info.service_tier.is_some()
                    {
                        self.apply_session_info(&info);
                    }
                    if let Some(value) = pending_full {
                        if let Some(pending) = parse_admission_rows(value) {
                            self.apply_pending_admissions(&pending, queue_fence, queue_held);
                        } else if let Some(held) = queue_held {
                            self.queue_held = held;
                        }
                    } else if let Some(value) = pending_partial {
                        if let Some(pending) = parse_admission_rows(value) {
                            self.apply_partial_pending_admissions(
                                &pending,
                                queue_fence,
                                queue_held,
                            );
                        } else if let Some(held) = queue_held {
                            self.queue_held = held;
                        }
                    } else if let Some(held) = queue_held {
                        self.queue_held = held;
                    }
                }
            }
            "session.title" => {
                if let Some(sid) = event.session_id.as_deref()
                    && self.runtime_session.as_deref() == Some(sid)
                {
                    self.note_generation(event_generation);
                }
                let sid = event
                    .payload
                    .get("session_id")
                    .and_then(Value::as_str)
                    .or(event.session_id.as_deref());
                let title = event.payload.get("title").and_then(Value::as_str);
                if let (Some(sid), Some(title)) = (sid, title) {
                    if self.runtime_session.as_deref() == Some(sid) {
                        self.title = title.to_owned();
                    }
                    let stored_for_runtime = self
                        .active_sessions
                        .iter()
                        .find(|(_, entry)| entry.runtime_id == sid)
                        .map(|(stored, _)| stored.clone());
                    if let Some(row) = self.sessions.iter_mut().find(|row| {
                        row.id == sid
                            || stored_for_runtime
                                .as_deref()
                                .is_some_and(|stored| stored == row.id)
                    }) {
                        row.title = title.to_owned();
                    }
                }
            }
            "sessions.changed" | "projects.changed" => {
                if !self.busy {
                    self.refresh_sessions();
                }
            }
            "session.replay_gap" => {
                let for_active = event
                    .session_id
                    .as_deref()
                    .is_none_or(|session_id| self.runtime_session.as_deref() == Some(session_id));
                if for_active {
                    self.replay_gap_pending = true;
                    self.note = Some(
                        "The gateway could not replay every missed event; refreshing the session snapshot…"
                            .to_owned(),
                    );
                }
            }
            "message.start"
            | "message.delta"
            | "reasoning.delta"
            | "reasoning.available"
            | "message.complete"
            | "tool.start"
            | "tool.progress"
            | "tool.complete"
            | "error" => {
                if let Some(sid) = event.session_id.as_deref() {
                    if self.runtime_session.as_deref() != Some(sid) {
                        return;
                    }
                } else if self.runtime_session.is_none() {
                    return;
                }
                // Replay or in-flight events from an older execution generation must not append
                // to the current turn's transcript.
                if let (Some(generation), Some(current)) =
                    (event_generation, self.execution_generation)
                    && generation < current
                {
                    return;
                }
                self.note_generation(event_generation);
                let starts = event.kind == "message.start";
                let completes = event.kind == "message.complete";
                let own_start = starts && self.own_prompt_pending;
                if starts {
                    self.own_prompt_pending = false;
                    self.external_turn = !own_start;
                }
                let now = unix_now();
                self.timeline.apply_event_at(&event, Some(now));
                self.sync_stream_reveal();
                self.note_live_tool_preview(&event, now);
                if starts {
                    if !own_start {
                        self.busy = true;
                        self.can_stop = event_generation.is_some();
                        let insert_at = self.timeline.entries().len();
                        self.external_turn_insert_at = Some(insert_at);
                        self.refresh_external_transcript(Some(insert_at));
                    } else {
                        self.external_turn_insert_at = None;
                    }
                }
                if completes {
                    self.busy = false;
                    self.can_stop = false;
                    self.own_prompt_pending = false;
                    self.note = None;
                    self.pending_approval = None;
                    self.clear_clarify_prompts();
                    let external = self.external_turn;
                    let insert_at = self.external_turn_insert_at.take();
                    self.external_turn = false;
                    if external {
                        self.refresh_external_transcript(insert_at);
                    }
                } else if event.kind == "error" && self.external_turn {
                    let insert_at = self.external_turn_insert_at.take();
                    self.external_turn = false;
                    self.refresh_external_transcript(insert_at);
                }
            }
            _ => {
                if let Some(sid) = event.session_id.as_deref()
                    && self.runtime_session.as_deref() == Some(sid)
                {
                    self.note_generation(event_generation);
                }
            }
        }
    }

    fn on_canonical_approval_request(
        &mut self,
        event: &GatewayEvent,
        event_generation: Option<i64>,
    ) {
        let Some(runtime) = self.runtime_session.clone() else {
            return;
        };
        if event.session_id.as_deref() != Some(runtime.as_str()) {
            return;
        }
        let Some(prompt_id) = event
            .payload
            .get("prompt_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
        else {
            self.note = Some("Ignored a malformed approval prompt (no prompt_id).".to_owned());
            return;
        };
        let Some(generation) = event
            .payload
            .get("execution_generation")
            .and_then(Value::as_i64)
            .or(event_generation)
        else {
            self.note =
                Some("Ignored a malformed approval prompt (no execution_generation).".to_owned());
            return;
        };

        let current = self.execution_generation;
        self.note_generation(Some(generation));

        // A prompt from a superseded generation, or a second concurrent prompt, is denied so the
        // owner is never left waiting on a card this single-card UI cannot show.
        if current.is_some_and(|current| generation < current) {
            self.send_canonical_approval(&runtime, generation, &prompt_id, "deny");
            self.note =
                Some("Declined an approval from an earlier execution generation.".to_owned());
            return;
        }
        if self.pending_approval.is_some() {
            self.send_canonical_approval(&runtime, generation, &prompt_id, "deny");
            self.note = Some(
                "Declined a second approval while another is already awaiting an answer."
                    .to_owned(),
            );
            return;
        }

        match ApprovalRequest::from_params(&event.payload) {
            Ok(mut request) => {
                request.request_id = prompt_id.clone();
                self.pending_approval = Some(PendingApproval::new(
                    ApprovalReply::Canonical {
                        prompt_id,
                        execution_generation: generation,
                    },
                    request,
                ));
                self.approval_command_draft = None;
                self.note = None;
            }
            Err(error) => {
                self.send_canonical_approval(&runtime, generation, &prompt_id, "deny");
                self.note = Some(format!("Declined a malformed approval prompt ({error})."));
            }
        }
    }

    fn on_canonical_clarify_request(
        &mut self,
        event: &GatewayEvent,
        event_generation: Option<i64>,
    ) {
        let Some(runtime) = self.runtime_session.clone() else {
            return;
        };
        if event.session_id.as_deref() != Some(runtime.as_str()) {
            return;
        }
        let Some(prompt_id) = event
            .payload
            .get("prompt_id")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
        else {
            self.note = Some("Ignored a malformed clarify prompt (no prompt_id).".to_owned());
            return;
        };
        if self.settled_clarify_ids.contains(&prompt_id)
            || self
                .pending_clarify
                .as_ref()
                .is_some_and(|pending| pending.prompt_id == prompt_id)
            || self
                .pending_clarifies
                .iter()
                .any(|pending| pending.prompt_id == prompt_id)
        {
            return;
        }
        let Some(generation) = event
            .payload
            .get("execution_generation")
            .and_then(Value::as_i64)
            .or(event_generation)
        else {
            self.note =
                Some("Ignored a malformed clarify prompt (no execution_generation).".to_owned());
            return;
        };

        let current = self.execution_generation;
        self.note_generation(Some(generation));
        if current.is_some_and(|current| generation < current) {
            self.send_canonical_clarify_skip(&runtime, generation, &prompt_id);
            self.note =
                Some("Skipped a clarify question from an earlier execution generation.".to_owned());
            return;
        }

        let request = match ClarifyPrompt::from_params(&event.payload) {
            Ok(request) => request,
            Err(error) => {
                self.send_canonical_clarify_skip(&runtime, generation, &prompt_id);
                self.note = Some(format!("Skipped a malformed clarify prompt ({error})."));
                return;
            }
        };
        let pending = PendingClarify::new(
            ClarifyReply::Canonical {
                prompt_id,
                execution_generation: generation,
                runtime: runtime.clone(),
            },
            request,
        );
        if pending.questions.is_empty() {
            if let ClarifyReply::Canonical { prompt_id, .. } = &pending.reply {
                self.send_canonical_clarify_skip(&runtime, generation, prompt_id);
            }
            self.note = Some("Skipped a clarify prompt with no question text.".to_owned());
            return;
        }
        if self.pending_clarify.is_none() {
            self.pending_clarify = Some(pending);
            self.note = None;
        } else {
            self.pending_clarifies.push_back(pending);
            self.note = Some("A new clarify question is waiting behind the open one.".to_owned());
        }
    }

    fn send_canonical_clarify_skip(&self, runtime: &str, generation: i64, prompt_id: &str) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let params = clarify_skip_params(runtime, generation, prompt_id);
        let _ = rune::task::spawn("hermes clarify.respond", move || {
            let _ = client.request("clarify.respond", params);
        });
    }

    fn settle_clarify(&mut self, prompt_id: &str) {
        self.settled_clarify_ids.insert(prompt_id.to_owned());
        if self
            .pending_clarify
            .as_ref()
            .is_some_and(|pending| pending.prompt_id == prompt_id)
        {
            self.advance_clarify_queue();
            return;
        }
        if let Some(position) = self
            .pending_clarifies
            .iter()
            .position(|pending| pending.prompt_id == prompt_id)
        {
            self.pending_clarifies.remove(position);
        }
    }

    fn advance_clarify_queue(&mut self) {
        if let Some(done) = self.pending_clarify.take() {
            for question in &done.questions {
                self.clarify_drafts.remove(&done.draft_key(&question.qid));
            }
        }
        self.pending_clarify = self.pending_clarifies.pop_front();
    }

    fn clear_clarify_prompts(&mut self) {
        self.clear_clarify_prompts_keep_requests();
        self.pending_server_request = None;
        self.queued_server_requests.clear();
        self.server_request_submitting = false;
        self.server_request_draft = TextEdit::new("");
    }

    /// Clear clarify cards only, preserving server-request cards and drafts across a reconnect.
    fn clear_clarify_prompts_keep_requests(&mut self) {
        self.pending_clarify = None;
        self.pending_clarifies.clear();
        self.clarify_drafts.clear();
        self.settled_clarify_ids.clear();
        // A reconnect changes the socket; an in-flight answer from the old one is moot, while
        // the card and draft stay available for retry on the new connection.
        self.server_request_submitting = false;
    }

    fn restore_failed_clarify(&mut self, mut pending: PendingClarify, message: String) {
        if self.settled_clarify_ids.contains(&pending.prompt_id) {
            return;
        }
        pending.error = Some(message);
        if let Some(current) = self.pending_clarify.take() {
            self.pending_clarifies.push_front(current);
        }
        self.pending_clarify = Some(pending);
    }

    fn send_canonical_approval(
        &self,
        runtime: &str,
        generation: i64,
        prompt_id: &str,
        choice: &str,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let params = approval_respond_params(runtime, generation, prompt_id, choice);
        let _ = rune::task::spawn("hermes approval auto-response", move || {
            let _ = client.request("approval.respond", params);
        });
    }

    // ── Demo scenes (no network) ────────────────────────────────────────────────────────────

    pub fn demo_scene(name: &str) -> Self {
        let mut state = Self::new(Endpoint::default(), None);
        state.demo = true;
        state.appearance = Some(name != "light");
        state.phase = Phase::Ready;
        state.host = "demo fixtures".to_owned();
        state.auto_selected = true;
        state.sessions = demo_sessions();
        state.archived_sessions = demo_archived_sessions();
        match name {
            "empty" => {
                state.title = "New chat".to_owned();
            }
            "connecting" => {
                state.phase = Phase::Connecting;
                state.host = "192.168.1.146:9119".to_owned();
                state.title = "Connecting".to_owned();
            }
            "clarify" => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.busy = true;
                state.can_stop = true;
                state.pending_clarify = Some(demo_clarify());
            }
            "approval" => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.busy = true;
                state.can_stop = true;
                state.pending_approval =
                    Some(PendingApproval::new(ApprovalReply::Demo, demo_approval()));
            }
            "streaming" => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.timeline.apply_event(&GatewayEvent::new(
                    "message.delta",
                    Some("demo-runtime"),
                    json!({"text": "\n\n**Checking** the live stream: `message.delta` events are arriving and this "}),
                ));
                state.busy = true;
                state.can_stop = true;
            }
            "signin" => {
                state.title = "Sign in".to_owned();
                state.sessions = Vec::new();
                state.phase = Phase::SignInRequired;
                state.host = "hermes.example.test".to_owned();
                state.sign_in = Some(SignInState::new(
                    "https://hermes.example.test".to_owned(),
                    "hermes.example.test".to_owned(),
                    vec![AuthProvider {
                        name: "basic".to_owned(),
                        display_name: "Username & Password".to_owned(),
                        supports_password: true,
                        supports_oauth: false,
                        login_url: None,
                        description: String::new(),
                    }],
                    "basic".to_owned(),
                    Vec::new(),
                ));
            }
            "signin-oauth" => {
                state.title = "Sign in".to_owned();
                state.sessions = Vec::new();
                state.phase = Phase::SignInRequired;
                state.host = "hermes.example.test".to_owned();
                state.sign_in = Some(SignInState::new(
                    "https://hermes.example.test".to_owned(),
                    "hermes.example.test".to_owned(),
                    vec![AuthProvider {
                        name: "nous".to_owned(),
                        display_name: "Nous Portal".to_owned(),
                        supports_password: false,
                        supports_oauth: true,
                        login_url: None,
                        description: "Sign in with your Nous account.".to_owned(),
                    }],
                    "nous".to_owned(),
                    vec!["native_pkce".to_owned()],
                ));
            }
            "reauth" => {
                state.title = "Session expired".to_owned();
                state.selected = Some("demo-rust".to_owned());
                state.timeline = demo_timeline();
                state.phase = Phase::SignInRequired;
                state.host = "hermes.example.test".to_owned();
                let mut sign_in = SignInState::new(
                    "https://hermes.example.test".to_owned(),
                    "hermes.example.test".to_owned(),
                    vec![AuthProvider {
                        name: "basic".to_owned(),
                        display_name: "Username & Password".to_owned(),
                        supports_password: true,
                        supports_oauth: false,
                        login_url: None,
                        description: String::new(),
                    }],
                    "basic".to_owned(),
                    Vec::new(),
                );
                sign_in.reauth = true;
                sign_in.reauth_message =
                    Some("Your remote session expired. Sign in again to continue.".to_owned());
                state.sign_in = Some(sign_in);
            }
            "disconnected" => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.phase = Phase::Disconnected;
                state.error = Some(
                    "Connection closed: gateway socket ended. Retry mints a fresh attach ticket."
                        .to_owned(),
                );
            }
            "media" => {
                state.selected = Some("demo-rust".to_owned());
                state.runtime_session = Some("demo-runtime".to_owned());
                state.title = "Media rendering".to_owned();
                state.timeline = demo_media_timeline();
                state.media.preload_fixture(
                    "/home/wysota/.hermes/cache/scratch/cat.jpg",
                    include_bytes!("../../../fixtures/demo-cat.png"),
                );
                state.draft = TextEdit::new("Show me another picture");
            }
            "light" => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.draft = TextEdit::new("Explain the approval bridge");
            }
            // "demo" and any unknown scene name.
            _ => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.runtime_session = Some("demo-runtime".to_owned());
                state.draft = TextEdit::new("Explain the approval bridge");
            }
        }
        state.sessions_total = state.sessions.len() as i64;
        state.loading_more_sessions = false;
        state.pending_resume = false;
        state.reconnect_attempt = 0;
        state.auto_reconnect = false;
        state.profiles = demo_profiles();
        state.profile = "default".to_owned();
        state.prompt_history = vec![
            "Explain the approval bridge".to_owned(),
            "Summarize today's sessions".to_owned(),
        ];
        state.model_providers = demo_model_providers();
        let default_model = ModelChoice {
            provider: "anthropic".to_owned(),
            provider_label: "Anthropic".to_owned(),
            model: "claude-sonnet-4.5".to_owned(),
        };
        state.default_model = Some(default_model.clone());
        state.recent_models = vec![
            default_model.clone(),
            ModelChoice {
                provider: "opencode-go".to_owned(),
                provider_label: "OpenCode Go".to_owned(),
                model: "deepseek-v4-flash".to_owned(),
            },
        ];
        if state.selected.is_some() {
            state.active_model = Some(default_model.clone());
        }
        state.reasoning_effort = "medium".to_owned();
        state.reasoning_effort_wire = "medium".to_owned();
        state.fast_mode = false;
        state.service_tier = "normal".to_owned();
        if name == "models" {
            state.model_picker_open = true;
        }
        if name == "model-options" {
            state.model_options_open = true;
        }
        if name == "settings" {
            state.selected = Some("demo-rust".to_owned());
            state.title = "Settings demo".to_owned();
            state.timeline = demo_timeline();
            state.draft = TextEdit::new("Explain the approval bridge");
            state.settings_open = true;
        }
        if name == "session-menu" {
            state.selected = Some("demo-rust".to_owned());
            state.title = "Session menu demo".to_owned();
            state.timeline = demo_timeline();
            state.draft = TextEdit::new("Explain the approval bridge");
            state.session_menu_open = true;
        }
        if name == "profiles" {
            state.selected = Some("demo-rust".to_owned());
            state.title = "Multi-profile demo".to_owned();
            state.timeline = demo_timeline();
            state.draft = TextEdit::new("Explain the approval bridge");
            state.profile_picker_open = true;
        }
        if matches!(
            name,
            "agents"
                | "agent-instructions"
                | "agent-model"
                | "agent-create"
                | "agent-chat"
                | "agent-memory"
                | "agent-workspace"
                | "agent-limits"
                | "agent-safety"
                | "agent-skills"
                | "agent-toolsets"
                | "agent-mcp"
        ) {
            state.selected = Some("demo-rust".to_owned());
            state.title = method_title_for_scene(name).to_owned();
            state.timeline = demo_timeline();
            state.draft = TextEdit::new("Explain the approval bridge");
            state.agents_open = true;
            state.agent_settings_profile = Some("research".to_owned());
            state.agent_title_draft = TextEdit::new("Research");
            state.load_agent_describe();
            state.load_agent_models();
            match name {
                "agent-instructions" => {
                    state.set_agent_section(AgentSection::Instructions);
                }
                "agent-model" => {
                    state.set_agent_section(AgentSection::Model);
                }
                "agent-create" => {
                    state.open_create_agent_dialog(None);
                }
                "agent-chat" => {
                    state.set_agent_section(AgentSection::Chat);
                }
                "agent-memory" => {
                    state.set_agent_section(AgentSection::Memory);
                }
                "agent-workspace" => {
                    state.set_agent_section(AgentSection::Workspace);
                }
                "agent-limits" => {
                    state.set_agent_section(AgentSection::Limits);
                }
                "agent-safety" => {
                    state.set_agent_section(AgentSection::Safety);
                }
                "agent-skills" => {
                    state.set_agent_section(AgentSection::Skills);
                }
                "agent-toolsets" => {
                    state.set_agent_section(AgentSection::Toolsets);
                }
                "agent-mcp" => {
                    state.set_agent_section(AgentSection::McpServers);
                }
                _ => {}
            }
        }
        if name == "attachments" {
            state.selected = Some("demo-rust".to_owned());
            state.title = "Attachments demo".to_owned();
            state.timeline = demo_timeline();
            state.draft = TextEdit::new("Compare these attachments");
            state.add_attachment_bytes(
                "cat-preview.png".to_owned(),
                include_bytes!("../../../fixtures/demo-cat.png").to_vec(),
            );
            state.add_attachment_bytes(
                "notes.txt".to_owned(),
                b"release checklist\n- verify media\n- test rewind\n".to_vec(),
            );
        }
        state
    }

    fn demo_send(&mut self, prompt: &str, attachments: &[String], previews: &[String]) {
        self.timeline.add_user_message_with_attachments(
            prompt,
            attachments.to_vec(),
            previews.to_vec(),
            Some(unix_now()),
        );
        self.demo_reply(prompt);
    }

    fn demo_reply(&mut self, prompt: &str) {
        let reply = format!(
            "This is a **demo reply** — no model was called.\n\nYou wrote:\n\n> {}\n\n```rust\nfn main() {{\n    println!(\"Rune renders natively\");\n}}\n```\n\n- The real client streams `message.delta` events.\n- Tool calls appear as compact rows.",
            clip(prompt, 200)
        );
        self.timeline
            .apply_event(&GatewayEvent::new("message.start", None, json!({})));
        self.timeline.apply_event(&GatewayEvent::new(
            "message.complete",
            None,
            json!({"text": reply}),
        ));
        self.note =
            Some("Demo mode: the reply was generated locally and nothing was sent.".to_owned());
    }
}

/// Apply the resolved browser authorize URL to the sign-in card. A gateway-hosted authorize
/// page cannot receive custom headers from the browser, so surface that limitation alongside
/// the still-usable manual link.
#[cfg(test)]
static TEST_OPENED_SIGN_IN_URLS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
#[cfg(test)]
static TEST_SIGN_IN_BROWSER_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
#[cfg(test)]
static TEST_OAUTH_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn open_sign_in_browser(url: &str) -> Result<(), ProtocolError> {
    #[cfg(test)]
    {
        if let Some(error) = TEST_SIGN_IN_BROWSER_ERROR
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            return Err(ProtocolError::Transport(error));
        }
        TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(url.to_owned());
        Ok(())
    }
    #[cfg(not(test))]
    {
        hermes_protocol::open_browser(url)
    }
}

fn apply_oauth_authorize_launch(
    sign_in: &mut SignInState,
    launch: hermes_protocol::NativeAuthorizeLaunch,
) {
    sign_in.oauth_url = Some(launch.url);
    sign_in.error = launch.browser_limitation;
}

fn oauth_attempt_current(state: &State, generation: u64, cancel: &Arc<AtomicBool>) -> bool {
    state.connect_gen == generation
        && !cancel.load(Ordering::Acquire)
        && state
            .sign_in
            .as_ref()
            .and_then(|sign_in| sign_in.oauth_cancel.as_ref())
            .is_some_and(|current| Arc::ptr_eq(current, cancel))
}
/// Open one stored session using `session.activate`, falling back to `session.resume` with
/// reattach params when an older gateway answers -32601. Returns the snapshot and whether
/// activate is known to be unavailable for this connection.
fn request_session_snapshot(
    requested: &str,
    activate_unavailable: bool,
    mut request: impl FnMut(&str, serde_json::Value) -> Result<serde_json::Value, ProtocolError>,
) -> (Result<SessionResumeResult, ProtocolError>, bool) {
    if activate_unavailable {
        let result = request("session.resume", reattach_session_params(requested))
            .and_then(|value| parse_value::<SessionResumeResult>(value, "session.resume"));
        return (result, true);
    }
    match request("session.activate", session_activate_params(requested, None)) {
        Ok(value) => (
            parse_value::<SessionResumeResult>(value, "session.activate"),
            false,
        ),
        Err(error) if error.is_method_not_found() => {
            let result = request("session.resume", reattach_session_params(requested))
                .and_then(|value| parse_value::<SessionResumeResult>(value, "session.resume"));
            (result, true)
        }
        Err(error) => (Err(error), false),
    }
}

fn parse_admission_rows(value: &Value) -> Option<Vec<AdmissionStatus>> {
    let rows = value.as_array()?;
    let mut parsed = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        match serde_json::from_value::<AdmissionStatus>(row.clone()) {
            Ok(status) => parsed.push(status),
            Err(_) => {
                #[cfg(debug_assertions)]
                eprintln!("hermes-rune: skipped malformed pending admission row {index}");
            }
        }
    }
    Some(parsed)
}

fn pending_clarify_locks(
    answers: &[(String, Option<String>)],
    locked_qids: &HashSet<String>,
) -> Vec<(String, Option<String>)> {
    answers
        .iter()
        .filter(|(qid, _)| !locked_qids.contains(qid))
        .cloned()
        .collect()
}

fn is_transcript_or_prompt_event(kind: &str) -> bool {
    kind == "error"
        || [
            "message.",
            "tool.",
            "reasoning.",
            "approval.",
            "clarify.",
            "prompt.",
        ]
        .iter()
        .any(|prefix| kind.starts_with(prefix))
}

fn is_session_usage_snapshot(payload: &Value) -> bool {
    let Some(fields) = payload.as_object() else {
        return false;
    };
    [
        "model",
        "input",
        "output",
        "reasoning",
        "prompt",
        "completion",
        "total",
        "calls",
        "compressions",
        "context_used",
        "context_max",
        "context_percent",
        "context_source",
        "context_estimated",
        "cache_hit_pct",
        "cache_read",
        "cache_write",
        "avg_latency_s",
        "avg_tps",
        "active_subagents",
        "dev_credits_spent_micros",
        "cost_usd",
        "cost_status",
        "plan_gauge",
        "credits_lines",
        "credits_usage_window",
        "nous_route",
    ]
    .iter()
    .any(|key| fields.contains_key(*key))
}

/// Resolve a gateway export result, replacing a missing `session.export` method with the
/// fallback snapshot captured when the export started (so switching sessions meanwhile cannot
/// leak another transcript into the file).
fn resolve_session_export_result(
    result: Result<SessionExportResult, ProtocolError>,
    fallback: SessionExportResult,
) -> Result<SessionExportResult, ProtocolError> {
    match result {
        Err(error) if error.is_method_not_found() => Ok(fallback),
        other => other,
    }
}

fn save_session_export_file(
    path: &std::path::Path,
    result: Result<SessionExportResult, ProtocolError>,
) -> Result<(), String> {
    match result {
        Ok(export) => std::fs::write(path, export.content.as_bytes())
            .map_err(|error| format!("Could not save transcript: {error}")),
        Err(error) => Err(format!("Export failed: {}", friendly_error(&error))),
    }
}

/// Fetch raw REST transcript rows (including user prompts and tool result bodies) for one session.
fn fetch_session_messages(
    route: &ConnectionRoute,
    profile: &str,
    profile_home: Option<&str>,
    session_id: &str,
) -> Result<SessionMessagesResult, ProtocolError> {
    let mut path = format!(
        "/api/sessions/{}/messages?limit=500&order=latest&include_compacted=true&tool_preview_chars=65536",
        encode_path_segment(session_id)
    );
    if profile != "default" {
        path.push_str("&profile=");
        path.push_str(&encode_path_segment(profile));
    }
    let value = route.profile_rest(profile_home, "GET", &path, None)?;
    parse_value(value, "session.messages")
}

/// Restore an archived session through the gateway's fenced REST PATCH. Reads the mutation
/// snapshot for the current revision, then patches only `archived: false` with a request id.
fn restore_archived_session_rest(
    route: &ConnectionRoute,
    profile: &str,
    profile_home: Option<&str>,
    session_id: &str,
) -> Result<(), ProtocolError> {
    let profile_query = (!profile.trim().is_empty() && !profile.eq_ignore_ascii_case("default"))
        .then_some(profile.trim());
    let snapshot_path = hermes_protocol::restore_session_snapshot_path(session_id, profile_query);
    let snapshot = route.profile_rest(profile_home, "GET", &snapshot_path, None)?;
    let snapshot = hermes_protocol::parse_restore_snapshot(&snapshot)?;
    let body =
        hermes_protocol::restore_session_patch_body(profile_query, snapshot, &fresh_id("restore"));
    let patch_path = hermes_protocol::restore_session_patch_path(session_id, profile_query);
    route.profile_rest(profile_home, "PATCH", &patch_path, Some(&body))?;
    Ok(())
}

fn provider_label_for(providers: &[ModelProvider], slug: &str) -> String {
    providers
        .iter()
        .find(|provider| provider.slug == slug)
        .map(|provider| {
            let name = provider.name.trim();
            if name.is_empty() {
                slug.to_owned()
            } else {
                name.to_owned()
            }
        })
        .unwrap_or_else(|| slug.to_owned())
}

struct LiveFence {
    runtime_id: String,
    stored_session_id: Option<String>,
    revision: i64,
    execution_generation: i64,
    info: Option<SessionInfoLite>,
}

/// Make sure the selected conversation has a live runtime and current revision/generation fences.
/// A conversation only being viewed from history is resumed (history omitted) first.
fn ensure_live_session_blocking(
    client: &GatewayClient,
    selected: Option<String>,
    runtime: Option<String>,
    revision: Option<i64>,
    execution_generation: Option<i64>,
) -> Result<LiveFence, ProtocolError> {
    if let (Some(runtime_id), Some(revision), Some(execution_generation)) =
        (runtime.clone(), revision, execution_generation)
    {
        return Ok(LiveFence {
            runtime_id,
            stored_session_id: selected,
            revision,
            execution_generation,
            info: None,
        });
    }
    let lookup = selected
        .or(runtime)
        .ok_or_else(|| ProtocolError::Rejected("No conversation is selected.".to_owned()))?;
    let snapshot: SessionResumeResult = parse_value(
        client.request("session.resume", resume_session_params(&lookup))?,
        "session.resume",
    )?;
    let revision = snapshot.revision.ok_or_else(|| {
        ProtocolError::Rejected(
            "The gateway did not report a session revision; reopen the conversation and try again."
                .to_owned(),
        )
    })?;
    let execution_generation = snapshot.execution_generation.ok_or_else(|| {
        ProtocolError::Rejected(
            "The gateway did not report an execution generation; reopen the conversation and try again."
                .to_owned(),
        )
    })?;
    Ok(LiveFence {
        runtime_id: snapshot.session_id,
        stored_session_id: snapshot.stored_session_id.or(Some(lookup)),
        revision,
        execution_generation,
        info: snapshot.info,
    })
}

struct AppliedOptions {
    revision: i64,
    generation: i64,
    effort: Option<String>,
    fast: Option<bool>,
    service_tier: Option<String>,
    deferred: bool,
}

/// Apply effort and/or fast changes on a live session and return the updated fences.
fn apply_options_blocking(
    client: &GatewayClient,
    runtime_id: &str,
    revision: i64,
    generation: i64,
    effort: Option<&str>,
    fast: Option<bool>,
) -> Result<AppliedOptions, ProtocolError> {
    let mut revision = revision;
    let mut generation = generation;
    let mut applied_effort = None;
    let mut applied_fast = None;
    let mut service_tier = None;
    let mut deferred = false;

    if let Some(effort) = effort
        .map(normalize_effort)
        .filter(|value| !value.is_empty())
    {
        let value = client.request(
            "session.mutate",
            reasoning_mutate_params(
                runtime_id,
                revision,
                generation,
                &effort,
                &fresh_id("reasoning"),
            ),
        )?;
        let receipt: ModelMutationReceipt = parse_value(value, "session.mutate")?;
        if receipt.confirm_required || receipt.status.as_deref() == Some("confirmation_required") {
            return Err(ProtocolError::Rejected(
                receipt
                    .confirm_message
                    .unwrap_or_else(|| "The gateway requires confirmation.".to_owned()),
            ));
        }
        revision = receipt.revision.unwrap_or(revision);
        generation = receipt.execution_generation.unwrap_or(generation);
        deferred |= receipt.status.as_deref() == Some("deferred");
        applied_effort = Some(receipt.effort.unwrap_or(effort));
    }

    if let Some(fast) = fast {
        let value = client.request("config.set", fast_config_set_params(runtime_id, fast))?;
        let receipt: ConfigSetReceipt = parse_value(value, "config.set")?;
        let (confirmed_fast, tier) = match receipt.value.as_ref().and_then(Value::as_str) {
            Some("fast") | Some("priority") => (true, "priority".to_owned()),
            Some("ultrafast") => (true, "ultrafast".to_owned()),
            Some("normal") | Some("off") => (false, "normal".to_owned()),
            Some(other) if !other.is_empty() => (fast, other.to_owned()),
            _ => (fast, if fast { "priority" } else { "normal" }.to_owned()),
        };
        applied_fast = Some(confirmed_fast);
        service_tier = Some(tier);
        deferred |= receipt.deferred.unwrap_or(false);
    }

    Ok(AppliedOptions {
        revision,
        generation,
        effort: applied_effort,
        fast: applied_fast,
        service_tier,
        deferred,
    })
}

struct ModelOptionOutcome {
    fence: LiveFence,
    applied: AppliedOptions,
}

struct ModelSwitchOutcome {
    runtime_id: String,
    stored_session_id: Option<String>,
    revision: i64,
    execution_generation: i64,
    deferred: bool,
    info: Option<SessionInfoLite>,
}

fn switch_model_blocking(
    client: &GatewayClient,
    selected: Option<String>,
    runtime: Option<String>,
    revision: Option<i64>,
    execution_generation: Option<i64>,
    choice: &ModelChoice,
    confirm: Option<&str>,
) -> Result<ModelSwitchOutcome, ProtocolError> {
    let fence =
        ensure_live_session_blocking(client, selected, runtime, revision, execution_generation)?;
    let params = match confirm {
        Some(token) => model_mutate_confirm_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            &choice.provider,
            &choice.model,
            token,
            &fresh_id("model"),
        ),
        None => model_mutate_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            &choice.provider,
            &choice.model,
            &fresh_id("model"),
        ),
    };
    let value = client.request("session.mutate", params)?;
    let receipt: ModelMutationReceipt = parse_value(value, "session.mutate")?;
    if receipt.confirm_required || receipt.status.as_deref() == Some("confirmation_required") {
        let message = receipt.confirm_message.unwrap_or_else(|| {
            "The gateway requires confirmation before switching to this model.".to_owned()
        });
        return Err(match receipt.confirm {
            Some(token) => ProtocolError::ConfirmationRequired { message, token },
            None => ProtocolError::Rejected(message),
        });
    }
    Ok(ModelSwitchOutcome {
        runtime_id: fence.runtime_id,
        stored_session_id: fence.stored_session_id,
        revision: receipt.revision.unwrap_or(fence.revision),
        execution_generation: receipt
            .execution_generation
            .unwrap_or(fence.execution_generation),
        deferred: receipt.status.as_deref() == Some("deferred"),
        info: fence.info,
    })
}

fn fetch_tree_sessions(client: &GatewayClient) -> Result<Vec<SessionRow>, ProtocolError> {
    let value = client.request("projects.tree", json!({}))?;
    let tree: hermes_protocol::ProjectsTreeResult = parse_value(value, "projects.tree")?;
    let mut rows = flatten_project_sessions(&tree, 80);
    // Match the REST recents filter, which hides archived rows and non-conversation sources.
    rows.retain(SessionRow::is_listed_session);
    Ok(rows)
}

fn parse_value<T: DeserializeOwned>(value: Value, what: &str) -> Result<T, ProtocolError> {
    serde_json::from_value(value)
        .map_err(|error| ProtocolError::InvalidFrame(format!("{what} result: {error}")))
}

#[derive(Clone)]
enum SessionAction {
    Rename(String),
    Archive(bool),
    Branch(Option<String>),
    Compress(Option<String>),
    Delete,
}

struct SessionActionResult {
    runtime_id: String,
    #[allow(dead_code)]
    stored_session_id: Option<String>,
    revision: i64,
    execution_generation: i64,
    value: Value,
}

fn session_action_blocking(
    client: &GatewayClient,
    selected: Option<String>,
    runtime: Option<String>,
    revision: Option<i64>,
    execution_generation: Option<i64>,
    action: SessionAction,
) -> Result<SessionActionResult, ProtocolError> {
    let fence =
        ensure_live_session_blocking(client, selected, runtime, revision, execution_generation)?;
    let params = match &action {
        SessionAction::Rename(title) => rename_mutate_params(
            &fence.runtime_id,
            fence.revision,
            title,
            &fresh_id("rename"),
        ),
        SessionAction::Archive(archived) => archive_mutate_params(
            &fence.runtime_id,
            fence.revision,
            *archived,
            &fresh_id("archive"),
        ),
        SessionAction::Branch(title) => branch_mutate_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            title.as_deref(),
            &fresh_id("branch"),
        ),
        SessionAction::Compress(focus) => compress_mutate_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            focus.as_deref(),
            &fresh_id("compress"),
        ),
        SessionAction::Delete => delete_mutate_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            &fresh_id("delete"),
        ),
    };
    let value = match client.request("session.mutate", params) {
        Ok(value) => value,
        // Older backends may lack the canonical delete operation but still expose the direct
        // stored-session method; keep that as a narrow fallback for a method-not-found answer.
        Err(ProtocolError::Rpc { code: -32601, .. }) if matches!(action, SessionAction::Delete) => {
            let stored = fence
                .stored_session_id
                .as_deref()
                .unwrap_or(&fence.runtime_id);
            client.request("session.delete", session_delete_params(stored))?
        }
        Err(error) => return Err(error),
    };
    let receipt: ModelMutationReceipt = parse_value(value.clone(), "session.mutate")?;
    if receipt.confirm_required || receipt.status.as_deref() == Some("confirmation_required") {
        return Err(ProtocolError::Rejected(
            receipt
                .confirm_message
                .unwrap_or_else(|| "The gateway requires confirmation.".to_owned()),
        ));
    }
    Ok(SessionActionResult {
        runtime_id: fence.runtime_id,
        stored_session_id: fence.stored_session_id,
        revision: receipt.revision.unwrap_or(fence.revision),
        execution_generation: receipt
            .execution_generation
            .unwrap_or(fence.execution_generation),
        value,
    })
}

/// Best-effort session-scoped `show_reasoning` toggle so the gateway streams `reasoning.delta`
/// frames to this GUI viewer. It never writes profile settings and never blocks sending a prompt.
fn request_live_reasoning(client: &GatewayClient, runtime_session_id: &str) {
    let _ = client.request(
        "config.set",
        show_reasoning_config_set_params(runtime_session_id, true),
    );
}

struct TurnRequest {
    generation: u64,
    seq: u64,
    view_seq: u64,
    selected: Option<String>,
    runtime: Option<String>,
    new_chat_model: Option<ModelChoice>,
    new_chat_reasoning: Option<String>,
    new_chat_service_tier: Option<String>,
    attachments: Vec<AttachmentUpload>,
}

struct TurnReceipt {
    generation: Option<i64>,
    user_row_id: Option<i64>,
    admission: Option<AdmissionStatus>,
}

/// Ensure a live runtime session exists and submit the prompt. Publishes the runtime id to state
/// before submitting so events emitted immediately after admission can be routed.
fn submit_turn(
    client: &GatewayClient,
    handle: &AppHandle<State>,
    turn: &TurnRequest,
    prompt: &str,
) -> Result<TurnReceipt, ProtocolError> {
    let TurnRequest {
        generation,
        seq,
        view_seq,
        selected,
        runtime,
        new_chat_model,
        new_chat_reasoning,
        new_chat_service_tier,
        attachments,
    } = turn;
    let (generation, seq, view_seq) = (*generation, *seq, *view_seq);
    let (selected, runtime, new_chat_model) =
        (selected.clone(), runtime.clone(), new_chat_model.clone());
    let mut choice_for_ui: Option<ModelChoice> = None;
    let (runtime_id, stored_id, session_generation, session_revision, session_info) =
        if let Some(runtime) = runtime {
            (runtime, selected, None, None, None)
        } else if let Some(stored) = selected {
            // Canonical resume contract only: legacy-only keys (`lazy`, `inline_images`, ...) are
            // refused by the canonical dispatcher with `4001 invalid_params`.
            let result = client.request("session.resume", resume_session_params(&stored))?;
            let resumed: SessionResumeResult = parse_value(result, "session.resume")?;
            let info = resumed.info.clone();
            (
                resumed.session_id,
                resumed.stored_session_id.or(Some(stored)),
                resumed.execution_generation,
                resumed.revision,
                info,
            )
        } else {
            let create_params = create_session_params_with_selection(
                &fresh_id("create"),
                new_chat_model
                    .as_ref()
                    .map(|choice| (choice.provider.as_str(), choice.model.as_str())),
                new_chat_reasoning.as_deref(),
                new_chat_service_tier.as_deref(),
            );
            let result = client.request("session.create", create_params)?;
            let created: SessionCreateResult = parse_value(result, "session.create")?;
            choice_for_ui = new_chat_model;
            (
                created.session_id,
                Some(created.stored_session_id),
                created.execution_generation,
                created.revision,
                None,
            )
        };

    // Ask this live session to stream provider reasoning as it arrives.
    request_live_reasoning(client, &runtime_id);

    // Stage attachments on the live runtime before submitting the text that references them.
    let mut attachment_refs = Vec::new();
    let mut image_attachments: Vec<(String, String)> = Vec::new();
    for upload in attachments {
        match upload.kind {
            AttachmentKind::Image => {
                let encoded = encode_base64(&upload.bytes);
                let upload_name = image_upload_name(&upload.name, &upload.bytes);
                let value = client.request(
                    "image.attach_bytes",
                    image_attach_bytes_params(&runtime_id, &encoded, &upload_name),
                )?;
                let attached: AttachedImageResult = parse_value(value, "image.attach_bytes")?;
                if !attached.attached {
                    return Err(ProtocolError::Rejected(attached.message.unwrap_or_else(
                        || format!("Could not attach image {}.", upload.name),
                    )));
                }
                let path = attached
                    .path
                    .filter(|path| !path.trim().is_empty())
                    .ok_or_else(|| {
                        ProtocolError::Rejected(format!(
                            "Gateway did not report a path for {}.",
                            upload.name
                        ))
                    })?;
                let mime = attached
                    .mime
                    .filter(|mime| !mime.trim().is_empty())
                    .unwrap_or_else(|| {
                        crate::media::image_mime_for_bytes(&upload.bytes)
                            .unwrap_or("image/png")
                            .to_owned()
                    });
                image_attachments.push((path, mime));
            }
            AttachmentKind::File => {
                let data_url = base64_data_url("application/octet-stream", &upload.bytes);
                let value = client.request(
                    "file.attach",
                    file_attach_data_url_params(&runtime_id, &upload.name, &data_url),
                )?;
                let attached: FileAttachResult = parse_value(value, "file.attach")?;
                if !attached.attached || attached.ref_text.trim().is_empty() {
                    return Err(ProtocolError::Rejected(
                        attached
                            .message
                            .unwrap_or_else(|| format!("Could not attach {}.", upload.name)),
                    ));
                }
                attachment_refs.push(attached.ref_text.trim().to_owned());
            }
        }
    }
    let final_prompt = if attachment_refs.is_empty() {
        prompt.to_owned()
    } else if prompt.trim().is_empty() {
        attachment_refs.join("\n")
    } else {
        format!("{}\n{}", attachment_refs.join("\n"), prompt)
    };
    let final_prompt = if final_prompt.trim().is_empty() && !image_attachments.is_empty() {
        "What do you see in this image?".to_owned()
    } else {
        final_prompt
    };

    let runtime_for_ui = runtime_id.clone();
    let stored_for_ui = stored_id.clone();
    let handle_for_publish = handle.clone();
    let prompt_for_ui = prompt.to_owned();
    handle_for_publish.update(move |s, tx| {
        if s.connect_gen != generation || s.send_seq != seq || s.history_seq != view_seq {
            return;
        }
        s.runtime_session = Some(runtime_for_ui);
        s.note_generation(session_generation);
        if let Some(revision) = session_revision {
            s.session_revision = Some(revision);
        }
        if let Some(info) = session_info {
            s.apply_session_info(&info);
        }
        if let Some(choice) = choice_for_ui {
            s.record_recent_model(&choice);
            s.active_model = Some(choice.clone());
            s.preferred_model = Some(choice);
            s.pending_model = None;
        }
        if let Some(stored) = stored_for_ui.filter(|stored| !stored.is_empty())
            && s.selected.is_none()
        {
            s.selected = Some(stored);
        }
        if (s.title == "Hermes" || s.title == "New chat") && !prompt_for_ui.trim().is_empty() {
            s.title = preview_title(&prompt_for_ui);
        }
        tx.instant();
    });

    let result = client.request(
        "prompt.submit",
        submit_prompt_params_with_attachments(
            &runtime_id,
            &final_prompt,
            &fresh_id("sub"),
            &image_attachments,
        ),
    )?;
    // The canonical receipt carries the admission's execution generation; older gateways omit it.
    let receipt: PromptSubmitResult = parse_value(result, "prompt.submit")?;
    Ok(TurnReceipt {
        generation: receipt.execution_generation.or(session_generation),
        user_row_id: receipt.user_row_id,
        admission: receipt.queued_admission(prompt),
    })
}

/// Give an image attachment a filename extension matching its bytes. The gateway's
/// `image.attach_bytes` trusts a filename suffix over magic bytes, so a dropped image with no
/// extension (or a mismatched one) would otherwise stage under the wrong type or be refused.
fn image_upload_name(name: &str, bytes: &[u8]) -> String {
    let Some(mime) = crate::media::image_mime_for_bytes(bytes) else {
        return name.to_owned();
    };
    let expected = match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let matches = crate::media::extension(name).is_some_and(|ext| match mime {
        "image/png" => ext == "png",
        "image/jpeg" => ext == "jpg" || ext == "jpeg",
        "image/gif" => ext == "gif",
        "image/webp" => ext == "webp",
        _ => false,
    });
    if matches {
        return name.to_owned();
    }
    let stem = name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or(name);
    format!("{stem}.{expected}")
}

struct RewriteOutcome {
    revision: i64,
    generation: Option<i64>,
    user_row_id: Option<i64>,
}

/// Rewind to the durable user row and resubmit new text, publishing the rewind to state before the
/// submit so events from the replacement turn have somewhere to land.
struct RewriteRequest {
    connect_gen: u64,
    seq: u64,
    view_seq: u64,
    selected: Option<String>,
    runtime: Option<String>,
    revision: Option<i64>,
    execution_generation: Option<i64>,
    row_id: i64,
    target_index: usize,
    text: String,
}

fn rewrite_turn_blocking(
    client: &GatewayClient,
    handle: &AppHandle<State>,
    request: &RewriteRequest,
) -> Result<RewriteOutcome, ProtocolError> {
    let RewriteRequest {
        connect_gen,
        seq,
        view_seq,
        selected,
        runtime,
        revision,
        execution_generation,
        row_id,
        target_index,
        text,
    } = request;
    let (connect_gen, seq, view_seq) = (*connect_gen, *seq, *view_seq);
    let (row_id, target_index) = (*row_id, *target_index);
    let text = text.as_str();
    let fence = ensure_live_session_blocking(
        client,
        selected.clone(),
        runtime.clone(),
        *revision,
        *execution_generation,
    )?;
    let value = client.request(
        "session.mutate",
        rewind_mutate_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            row_id,
            &fresh_id("rewind"),
        ),
    )?;
    let receipt: ModelMutationReceipt = parse_value(value, "session.mutate")?;
    if receipt.confirm_required || receipt.status.as_deref() == Some("confirmation_required") {
        return Err(ProtocolError::Rejected(
            receipt
                .confirm_message
                .unwrap_or_else(|| "The gateway requires confirmation.".to_owned()),
        ));
    }
    let revision = receipt.revision.unwrap_or(fence.revision);
    let generation = receipt
        .execution_generation
        .unwrap_or(fence.execution_generation);
    {
        let runtime_for_ui = fence.runtime_id.clone();
        let stored_for_ui = fence.stored_session_id.clone();
        let info = fence.info.clone();
        let text_for_ui = text.to_owned();
        handle.update(move |s, tx| {
            if s.connect_gen != connect_gen || s.send_seq != seq || s.history_seq != view_seq {
                return;
            }
            s.runtime_session = Some(runtime_for_ui);
            if let Some(stored) = stored_for_ui.filter(|stored| !stored.is_empty())
                && s.selected.is_none()
            {
                s.selected = Some(stored);
            }
            if let Some(info) = &info {
                s.apply_session_info(info);
            }
            s.session_revision = Some(revision);
            s.note_generation(Some(generation));
            s.timeline.truncate_from(target_index);
            s.reset_transcript_render_window();
            s.stream_reveal.clear();
            s.image_viewer = None;
            s.diagram_viewer = None;
            s.timeline.add_user_message(&text_for_ui, Some(unix_now()));
            s.own_prompt_pending = true;
            s.external_turn = false;
            s.external_turn_insert_at = None;
            s.busy = true;
            s.can_stop = false;
            s.pending_approval = None;
            s.clear_clarify_prompts();
            s.note = Some("Sending…".to_owned());
            tx.instant();
        });
    }
    request_live_reasoning(client, &fence.runtime_id);
    let result = client.request(
        "prompt.submit",
        submit_prompt_params(&fence.runtime_id, text, &fresh_id("sub")),
    )?;
    let submitted: PromptSubmitResult = parse_value(result, "prompt.submit")?;
    Ok(RewriteOutcome {
        revision,
        generation: submitted.execution_generation.or(Some(generation)),
        user_row_id: submitted.user_row_id,
    })
}

/// Expand a transcript media path to a local filesystem path. Remote gateway paths return None.
fn local_media_path(raw: &str) -> Option<String> {
    let path = raw.trim();
    if path.starts_with("http://") || path.starts_with("https://") || path.starts_with("data:") {
        return None;
    }
    let path = path.strip_prefix("file://").unwrap_or(path);
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var_os("HOME")?;
        return Some(
            std::path::PathBuf::from(home)
                .join(rest)
                .to_string_lossy()
                .into_owned(),
        );
    }
    Some(path.to_owned())
}

/// Result of the sidebar search chain: gateway RPC, then gateway REST, then local rows.
#[derive(Debug, Clone)]
pub(crate) enum SessionSearchOutcome {
    Results(SessionSearchResult),
    LocalFallback,
    Failed(ProtocolError),
}

/// Runs the gateway RPC first and, when it fails, the REST `/api/sessions/search` fallback.
/// Missing search support on both routes becomes a silent local fallback; real transport or
/// server errors stay visible in the sidebar.
pub(crate) fn resolve_session_search(
    rpc: &Result<SessionSearchResult, ProtocolError>,
    rest: impl FnOnce() -> Result<SessionSearchResult, ProtocolError>,
) -> SessionSearchOutcome {
    match rpc {
        Ok(result) => SessionSearchOutcome::Results(result.clone()),
        Err(error) if error.is_method_not_found() => match rest() {
            Ok(result) => SessionSearchOutcome::Results(result),
            Err(error) if error.is_session_search_unavailable() => {
                SessionSearchOutcome::LocalFallback
            }
            Err(error) => SessionSearchOutcome::Failed(error),
        },
        Err(error) => SessionSearchOutcome::Failed(error.clone()),
    }
}

/// Older gateways without message-level branch reject `through_message_id` (or the branch
/// operation itself). Surface a specific, actionable refusal instead of raw invalid_params.
fn is_unsupported_message_branch(error: &ProtocolError) -> bool {
    match error {
        ProtocolError::Rpc {
            code,
            message,
            data,
        } => {
            *code == -32601
                || *code == -32602
                || message.contains("through_message_id")
                || message.contains("invalid_params")
                || data
                    .as_ref()
                    .and_then(|value| value.get("reason"))
                    .and_then(Value::as_str)
                    == Some("invalid_params")
        }
        ProtocolError::Rejected(message) => {
            message.contains("through_message_id") || message.contains("invalid_params")
        }
        _ => false,
    }
}

pub(crate) fn friendly_error(error: &ProtocolError) -> String {
    if let Some(message) = error.friendly_refusal_message() {
        return message.to_owned();
    }
    if let ProtocolError::Rpc { message, data, .. } = error {
        let reason = data
            .as_ref()
            .and_then(|value| value.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or(message.as_str());
        let mapped = match reason {
            "fast_unavailable" => Some("Fast mode is not available for this model or route."),
            "revision_conflict" | "stale_generation" => {
                Some("The conversation changed on the gateway; please try again.")
            }
            "session_busy" => Some("The conversation is busy; finish the current turn first."),
            "model_resolution_failed" => {
                Some("The gateway could not resolve that model or provider.")
            }
            "not_found" => Some("That conversation is no longer available on the gateway."),
            _ => None,
        };
        if let Some(message) = mapped {
            return message.to_owned();
        }
    }
    clip(&error.to_string(), 320)
}

fn stream_line_count(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn stream_line_prefix(text: &str, lines: usize) -> &str {
    if lines == 0 {
        return "";
    }
    let mut seen = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '\n' {
            seen += 1;
            if seen == lines {
                return &text[..=index];
            }
        }
    }
    text
}

pub fn clip(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn preview_title(prompt: &str) -> String {
    clip(prompt.lines().next().unwrap_or(prompt), 48)
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn profile_label_for_name(name: &str) -> String {
    if name.trim().eq_ignore_ascii_case("default") {
        "Hermes".to_owned()
    } else {
        name.trim().to_owned()
    }
}

pub fn profile_label_for(profile: &ProfileRow) -> String {
    crate::agent_avatar::profile_title(profile)
}

pub fn is_valid_profile_name(name: &str) -> bool {
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    trimmed.len() <= 64
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

#[derive(Debug, Clone)]
enum AgentLookPatch {
    Title(String),
    Color(String),
    Shape { index: u8, inverted: bool },
    Photo { data_url: String, bytes: Arc<[u8]> },
    RemovePhoto,
}

fn mark_agent_photo_optimistic(row: &mut ProfileRow) {
    let mut meta = crate::agent_avatar::writable_bot_meta(row);
    meta.insert("imageKind".to_owned(), json!("photo"));
    meta.insert("custom".to_owned(), json!(true));
    row.ui_meta
        .insert("hermes-bots".to_owned(), Value::Object(meta));
    row.has_avatar = true;
}

fn apply_agent_look_optimistic(row: &mut ProfileRow, patch: &AgentLookPatch) {
    let mut meta = crate::agent_avatar::writable_bot_meta(row);
    match patch {
        AgentLookPatch::Title(title) => {
            let title = title.trim();
            if title.is_empty() {
                meta.remove("title");
            } else {
                meta.insert("title".to_owned(), json!(title));
            }
        }
        AgentLookPatch::Color(color) => {
            meta.insert("color".to_owned(), json!(color));
            meta.insert("custom".to_owned(), json!(true));
        }
        AgentLookPatch::Shape { index, inverted } => {
            meta.insert(
                "shape".to_owned(),
                json!(crate::agent_avatar::format_orb_shape(*index, *inverted)),
            );
            meta.insert("imageKind".to_owned(), json!("shape"));
            meta.insert("custom".to_owned(), json!(true));
            row.has_avatar = false;
        }
        AgentLookPatch::Photo { .. } => {
            meta.insert("imageKind".to_owned(), json!("photo"));
            meta.insert("custom".to_owned(), json!(true));
            row.has_avatar = true;
        }
        AgentLookPatch::RemovePhoto => {
            meta.insert("imageKind".to_owned(), json!("shape"));
            meta.insert("custom".to_owned(), json!(true));
            row.has_avatar = false;
        }
    }
    row.ui_meta
        .insert("hermes-bots".to_owned(), Value::Object(meta));
}

fn fetch_profile_row_blocking(
    client: &GatewayClient,
    name: &str,
) -> Result<ProfileRow, ProtocolError> {
    let value = client.request("profiles.list", profiles_list_params(false))?;
    let list: ProfilesListResult = parse_value(value, "profiles.list")?;
    list.profiles
        .into_iter()
        .find(|row| row.name == name)
        .ok_or_else(|| {
            ProtocolError::Rejected(format!("Profile `{name}` is not in the gateway roster."))
        })
}

fn configure_agent_look_blocking(
    client: &GatewayClient,
    name: &str,
    patch: &AgentLookPatch,
) -> Result<ProfileRow, ProtocolError> {
    let mut row = fetch_profile_row_blocking(client, name)?;
    for attempt in 0..3 {
        let mut bot = crate::agent_avatar::writable_bot_meta(&row);
        let mut clear_avatar = false;
        match patch {
            AgentLookPatch::Title(title) => {
                let title = title.trim();
                if title.is_empty() {
                    bot.remove("title");
                } else {
                    bot.insert("title".to_owned(), json!(title));
                }
            }
            AgentLookPatch::Color(color) => {
                bot.insert("color".to_owned(), json!(color));
                bot.insert("custom".to_owned(), json!(true));
            }
            AgentLookPatch::Shape { index, inverted } => {
                bot.insert(
                    "shape".to_owned(),
                    json!(crate::agent_avatar::format_orb_shape(*index, *inverted)),
                );
                bot.insert("imageKind".to_owned(), json!("shape"));
                bot.insert("custom".to_owned(), json!(true));
                clear_avatar = row.has_avatar;
            }
            AgentLookPatch::Photo { .. } => {
                bot.insert("imageKind".to_owned(), json!("photo"));
                bot.insert("custom".to_owned(), json!(true));
            }
            AgentLookPatch::RemovePhoto => {
                bot.insert("imageKind".to_owned(), json!("shape"));
                bot.insert("custom".to_owned(), json!(true));
                clear_avatar = row.has_avatar;
            }
        }
        let expected = row.bot_meta_revision();
        let params = profile_bot_meta_params(name, Value::Object(bot), expected);
        let value = client.request_for_profile(name, "profiles.configure", params)?;
        let result: ProfilesConfigureResult = parse_value(value, "profiles.configure")?;
        if result
            .applied
            .ui_meta_conflicts
            .as_ref()
            .is_some_and(|conflicts| !conflicts.is_empty())
        {
            if attempt == 2 {
                return Err(ProtocolError::Rejected(
                    "This agent changed on another client; try saving again.".to_owned(),
                ));
            }
            row = fetch_profile_row_blocking(client, name)?;
            continue;
        }
        if result.applied.ui_meta != Some(true) {
            return Err(ProtocolError::Rejected(
                "The gateway did not save the agent appearance.".to_owned(),
            ));
        }
        if let AgentLookPatch::Photo { data_url, .. } = patch {
            let value = client.request_for_profile(
                name,
                "profiles.set_asset",
                profile_set_asset_params(name, "avatar", data_url),
            )?;
            let _: ProfilesSetAssetResult = parse_value(value, "profiles.set_asset")?;
        } else if clear_avatar {
            let _ = client.request_for_profile(
                name,
                "profiles.set_asset",
                profile_clear_asset_params(name, "avatar"),
            );
        }
        return fetch_profile_row_blocking(client, name);
    }
    unreachable!("CAS loop returns on the last attempt")
}

fn method_title_for_scene(scene: &str) -> &'static str {
    match scene {
        "agent-instructions" => "Agent instructions",
        "agent-model" => "Agent model pin",
        "agent-create" => "New agent dialog",
        "agent-chat" => "Agent chat settings",
        "agent-memory" => "Agent memory settings",
        "agent-workspace" => "Agent workspace settings",
        "agent-limits" => "Agent limits",
        "agent-safety" => "Agent safety settings",
        "agent-skills" => "Agent skills",
        "agent-toolsets" => "Agent toolsets",
        "agent-mcp" => "Agent MCP servers",
        _ => "Agent appearance",
    }
}

fn names_same_set(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().all(|name| right.contains(name))
}

fn default_agent_config_value(kind: crate::agent_config::FieldKind) -> Value {
    use crate::agent_config::FieldKind;
    match kind {
        FieldKind::Bool => Value::Bool(false),
        FieldKind::Number => json!(0),
        FieldKind::List => Value::Array(Vec::new()),
        FieldKind::Select | FieldKind::String | FieldKind::Text => Value::String(String::new()),
    }
}

fn demo_default_toolset_enabled(name: &str) -> bool {
    matches!(name, "terminal" | "files" | "web" | "memory")
}

fn demo_agent_capabilities() -> (Vec<SkillEntry>, Vec<ToolsetEntry>, Vec<McpServerEntry>) {
    let skills = vec![
        SkillEntry {
            name: "browser".to_owned(),
            enabled: false,
        },
        SkillEntry {
            name: "code-review".to_owned(),
            enabled: true,
        },
        SkillEntry {
            name: "research".to_owned(),
            enabled: true,
        },
        SkillEntry {
            name: "writing".to_owned(),
            enabled: true,
        },
    ];
    let toolsets = [
        (
            "terminal",
            "Terminal",
            "Run shell commands inside the workspace.",
            4,
        ),
        (
            "files",
            "Files",
            "Read, write and search workspace files.",
            5,
        ),
        ("web", "Web", "Search the web and fetch pages.", 3),
        ("browser", "Browser", "Drive a real browser session.", 6),
        ("memory", "Memory", "Store and recall durable memories.", 2),
        (
            "delegation",
            "Delegation",
            "Spawn sub-agents for parallel work.",
            2,
        ),
    ]
    .into_iter()
    .map(|(name, label, description, tool_count)| ToolsetEntry {
        name: name.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        tool_count,
        enabled: demo_default_toolset_enabled(name),
    })
    .collect();
    let mcp_servers = vec![
        McpServerEntry {
            name: "github".to_owned(),
            enabled: true,
            transport: "stdio".to_owned(),
        },
        McpServerEntry {
            name: "postgres".to_owned(),
            enabled: false,
            transport: "http".to_owned(),
        },
    ];
    (skills, toolsets, mcp_servers)
}

fn demo_soul_for(profile: &ProfileRow) -> String {
    let label = profile_label_for(profile);
    let description = crate::agent_avatar::profile_description(profile);
    let focus = if description.trim().is_empty() {
        "Help the people you work with get clear, accurate answers.".to_owned()
    } else {
        description.trim().to_owned()
    };
    format!(
        "# {label}\n\nYou are {label}. {focus}\n\n## Working style\n\n- Be direct and explain your reasoning briefly.\n- Ask before taking irreversible actions.\n- Keep answers grounded in the files and tools you can actually see.\n"
    )
}

fn demo_profiles() -> Vec<ProfileRow> {
    let mut default = ProfileRow {
        name: "default".to_owned(),
        path: "/home/agent/.hermes".to_owned(),
        is_default: true,
        model: Some("claude-sonnet-4.5".to_owned()),
        provider: Some("anthropic".to_owned()),
        description: "Main Hermes assistant".to_owned(),
        display_name: "Hermes".to_owned(),
        ..ProfileRow::default()
    };
    crate::agent_avatar::set_demo_look(
        &mut default,
        Some("#0000f2"),
        Some("orb:30"),
        Some("Hermes"),
    );
    let mut research = ProfileRow {
        name: "research".to_owned(),
        path: "/home/agent/.hermes/profiles/research".to_owned(),
        is_default: false,
        model: Some("deepseek-v4-flash".to_owned()),
        provider: Some("opencode-go".to_owned()),
        description: "Research and summaries".to_owned(),
        display_name: "Research".to_owned(),
        ..ProfileRow::default()
    };
    crate::agent_avatar::set_demo_look(
        &mut research,
        Some("#6d28d9"),
        Some(&crate::agent_avatar::format_orb_shape(
            crate::agent_avatar::default_avatar_index("research"),
            false,
        )),
        Some("Research"),
    );
    let mut programmer = ProfileRow {
        name: "programmer".to_owned(),
        path: "/home/agent/.hermes/profiles/programmer".to_owned(),
        is_default: false,
        model: Some("claude-opus-4.1".to_owned()),
        provider: Some("anthropic".to_owned()),
        description: "Coding and review".to_owned(),
        display_name: "Programmer".to_owned(),
        ..ProfileRow::default()
    };
    crate::agent_avatar::set_demo_look(
        &mut programmer,
        Some("#00f279"),
        Some(&crate::agent_avatar::format_orb_shape(
            crate::agent_avatar::default_avatar_index("programmer"),
            true,
        )),
        Some("Programmer"),
    );
    vec![default, research, programmer]
}

fn demo_capabilities(entries: &[(&str, bool, bool)]) -> Option<HashMap<String, ModelCapabilities>> {
    Some(
        entries
            .iter()
            .map(|(model, fast, reasoning)| {
                (
                    (*model).to_owned(),
                    ModelCapabilities {
                        fast: *fast,
                        ultrafast: false,
                        daybreak: false,
                        context_window: Some(200_000),
                        reasoning: *reasoning,
                        can_disable_reasoning: Some(true),
                        reasoning_efforts: None,
                    },
                )
            })
            .collect(),
    )
}

fn demo_model_providers() -> Vec<ModelProvider> {
    vec![
        ModelProvider {
            slug: "anthropic".to_owned(),
            name: "Anthropic".to_owned(),
            models: vec![
                "claude-sonnet-4.5".to_owned(),
                "claude-opus-4.1".to_owned(),
                "claude-haiku-4.5".to_owned(),
            ],
            is_current: Some(true),
            authenticated: Some(true),
            warning: None,
            capabilities: demo_capabilities(&[
                ("claude-sonnet-4.5", true, true),
                ("claude-opus-4.1", true, true),
                ("claude-haiku-4.5", true, true),
            ]),
        },
        ModelProvider {
            slug: "opencode-go".to_owned(),
            name: "OpenCode Go".to_owned(),
            models: vec!["deepseek-v4-flash".to_owned(), "qwen3-coder".to_owned()],
            is_current: Some(false),
            authenticated: Some(false),
            warning: Some("API key expired".to_owned()),
            capabilities: {
                let mut caps = demo_capabilities(&[
                    ("deepseek-v4-flash", true, true),
                    ("qwen3-coder", false, false),
                ])
                .expect("demo capabilities");
                if let Some(flash) = caps.get_mut("deepseek-v4-flash") {
                    flash.reasoning_efforts = Some(vec![
                        "low".to_owned(),
                        "medium".to_owned(),
                        "high".to_owned(),
                    ]);
                }
                Some(caps)
            },
        },
    ]
}

pub fn demo_sessions() -> Vec<SessionRow> {
    vec![
        SessionRow {
            id: "demo-rust".to_owned(),
            title: "Porting the Hermes UI to Rune".to_owned(),
            preview: "Streaming chat, Markdown and approvals without Chromium".to_owned(),
            source: "desktop".to_owned(),
            model: "demo-model".to_owned(),
            message_count: 12,
            last_active: Some(unix_now() - 180.0),
            started_at: unix_now() - 900.0,
            ..SessionRow::default()
        },
        SessionRow {
            id: "demo-audit".to_owned(),
            title: "Audit the gateway reconnect path".to_owned(),
            preview: "What happens when the socket drops mid-turn?".to_owned(),
            source: "discord".to_owned(),
            model: "demo-model".to_owned(),
            message_count: 8,
            last_active: Some(unix_now() - 7_200.0),
            started_at: unix_now() - 8_000.0,
            ..SessionRow::default()
        },
        SessionRow {
            id: "demo-cron".to_owned(),
            title: "Morning repository digest".to_owned(),
            preview: "Scheduled summary".to_owned(),
            source: "cron".to_owned(),
            model: "demo-model".to_owned(),
            message_count: 4,
            last_active: Some(unix_now() - 86_400.0),
            started_at: unix_now() - 86_500.0,
            ..SessionRow::default()
        },
    ]
}

pub fn demo_archived_sessions() -> Vec<SessionRow> {
    vec![SessionRow {
        id: "demo-old".to_owned(),
        title: "Old gateway endpoint audit".to_owned(),
        preview: "Archived fixture available for restore".to_owned(),
        source: "desktop".to_owned(),
        model: "demo-model".to_owned(),
        message_count: 5,
        last_active: Some(unix_now() - 172_800.0),
        started_at: unix_now() - 173_000.0,
        archived: true,
        ..SessionRow::default()
    }]
}

fn demo_clarify() -> PendingClarify {
    let request = serde_json::from_value(json!({
        "kind": "clarify",
        "prompt_id": "demo-clarify",
        "execution_generation": 1,
        "question": "Which environment should the replay test target?",
        "choices": ["local mock gateway", "staging gateway"],
        "multi_select": false
    }))
    .unwrap_or_default();
    PendingClarify::new(ClarifyReply::Demo, request)
}

fn demo_approval() -> ApprovalRequest {
    serde_json::from_value(json!({
        "session_id": "demo-runtime",
        "request_id": "demo-request",
        "command": "rm -rf target/debug && cargo test -p hermes-protocol",
        "description": "The agent wants to clear the build cache before running the protocol tests.",
        "tool_name": "terminal",
        "choices": ["once", "session", "always", "deny"],
        "allow_session": true,
        "allow_permanent": true,
        "risk": "Deletes files under target/debug only.",
        "why": "Approval mode is `manual`; no saved allow rule covers this command."
    }))
    .unwrap_or_default()
}

fn demo_timeline() -> Timeline {
    let now = unix_now();
    let tool_start = now - 300.0;
    let mut timeline = Timeline::new();
    timeline.add_user_message(
        "Can you sketch how the Rune client should stream a reply and still show approvals?",
        Some(now - 600.0),
    );
    timeline.apply_event_at(
        &GatewayEvent::new(
            "tool.start",
            Some("demo-runtime"),
            json!({
                "tool_id": "demo-tool-1",
                "name": "read_file",
                "context": "Read gateway-contract.openrpc.json",
                "preview": "session.resume → prompt.submit → message.delta"
            }),
        ),
        Some(tool_start),
    );
    timeline.apply_event_at(
        &GatewayEvent::new(
            "tool.complete",
            Some("demo-runtime"),
            json!({
                "tool_id": "demo-tool-1",
                "name": "read_file",
                "summary": "Found message.delta, tool.start/complete and the approval server request."
            }),
        ),
        Some(tool_start + 281.0),
    );
    timeline.apply_event_at(
        &GatewayEvent::new(
            "reasoning.delta",
            Some("demo-runtime"),
            json!({
                "text": "The contract already covers tool events, so I'll summarize the main turn flow and call out the approval round-trip."
            }),
        ),
        Some(now - 19.5),
    );
    timeline.apply_event_at(
        &GatewayEvent::new("message.start", Some("demo-runtime"), json!({})),
        Some(now - 19.0),
    );
    let reply = r#"The spike keeps the **existing Hermes gateway** as the source of truth. The Rune process only renders state and sends RPCs.

## One turn

1. `session.resume` lazily builds the agent for a stored session.
2. `prompt.submit` admits the prompt; the reply arrives as `message.delta` events.
3. Tool activity arrives as `tool.start`, `tool.progress` and `tool.complete`.
4. A dangerous command arrives as an `approval` **server request**; the client answers with `{ "choice": "once" }`.

```rust
let target = resolve_target(&Endpoint::LocalAttach { hermes_bin: None })?;
let mut connection = GatewayClient::connect(target, ClientIdentity::default())?;
```

Inline `code`, *emphasis* and [links](https://hermes-agent.nousresearch.com/docs/) are rendered natively, with no DOM and no Chromium in the core window.

> Phase 0 is a vertical slice: prove the protocol and the feel before porting the long tail.

- Markdown blocks and fenced code
- Streaming deltas and tool rows
- Approval cards and reconnect handling"#;
    timeline.apply_event_at(
        &GatewayEvent::new(
            "message.complete",
            Some("demo-runtime"),
            json!({"text": reply}),
        ),
        Some(now - 1.0),
    );
    timeline
}

fn demo_media_timeline() -> Timeline {
    let mut timeline = Timeline::new();
    timeline.add_user_message("Show me a picture of a cat", Some(unix_now() - 120.0));
    timeline.apply_event(&GatewayEvent::new(
        "message.start",
        Some("demo-runtime"),
        json!({}),
    ));
    timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        Some("demo-runtime"),
        json!({"text": "MEDIA:/home/wysota/.hermes/cache/scratch/cat.jpg\n\nA sleepy orange tabby on a bed. Demo fixture loaded from `MEDIA:` — no gateway call."}),
    ));
    timeline
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_protocol::server_request_answer;

    #[test]
    fn choosing_a_model_for_a_new_chat_remembers_it_for_later_new_chats() {
        let mut state = State::demo_scene("empty");
        state.open_model_picker();
        assert!(state.model_picker_open);
        state.choose_model("opencode-go".to_owned(), "deepseek-v4-flash".to_owned());
        assert!(!state.model_picker_open);
        let pending = state.pending_model.as_ref().expect("pending pick");
        assert_eq!(pending.provider, "opencode-go");
        assert_eq!(pending.provider_label, "OpenCode Go");
        assert_eq!(pending.model, "deepseek-v4-flash");
        assert_eq!(state.displayed_model().unwrap().model, "deepseek-v4-flash");
        assert_eq!(
            state
                .recent_models
                .first()
                .map(|choice| choice.model.as_str()),
            Some("deepseek-v4-flash")
        );

        state.new_chat();
        assert!(state.pending_model.is_none());
        assert_eq!(
            state
                .preferred_model
                .as_ref()
                .map(|choice| choice.model.as_str()),
            Some("deepseek-v4-flash")
        );
        assert_eq!(state.displayed_model().unwrap().model, "deepseek-v4-flash");
    }

    #[test]
    fn choosing_a_model_on_an_idle_session_updates_the_active_model_in_demo() {
        let mut state = State::demo_scene("demo");
        state.choose_model("opencode-go".to_owned(), "qwen3-coder".to_owned());
        assert_eq!(
            state
                .active_model
                .as_ref()
                .map(|choice| choice.model.as_str()),
            Some("qwen3-coder")
        );
        let row = state
            .sessions
            .iter()
            .find(|row| row.id == "demo-rust")
            .unwrap();
        assert_eq!(row.model, "qwen3-coder");
    }

    #[test]
    fn picker_does_not_open_while_a_turn_is_busy() {
        let mut state = State::demo_scene("streaming");
        state.open_model_picker();
        assert!(!state.model_picker_open);
    }

    #[test]
    fn model_options_update_the_current_model_draft_policy() {
        let mut state = State::demo_scene("empty");
        state.toggle_model_options();
        assert!(state.model_options_open);
        state.set_model_effort("xhigh");
        assert_eq!(state.reasoning_effort, "xhigh");
        assert_eq!(resolved_effort(&state.reasoning_effort), "xhigh");
        state.toggle_model_thinking();
        assert_eq!(state.reasoning_effort, "none");
        state.toggle_model_thinking();
        assert_eq!(state.reasoning_effort, "medium");
        state.toggle_model_fast();
        assert!(state.fast_mode);
        assert_eq!(state.service_tier, "priority");

        state.choose_model("opencode-go".to_owned(), "qwen3-coder".to_owned());
        assert!(!state.displayed_model_has_options());
        state.toggle_model_options();
        assert!(!state.model_options_open);
        assert_eq!(state.reasoning_effort, "medium");

        state.choose_model("opencode-go".to_owned(), "deepseek-v4-flash".to_owned());
        assert!(state.displayed_model_has_options());
        state.set_model_effort("high");
        assert_eq!(state.reasoning_effort, "high");
        let caps = state
            .displayed_model_capabilities()
            .expect("deepseek capabilities");
        assert_eq!(
            caps.reasoning_efforts.as_deref(),
            Some(&["low".to_owned(), "medium".to_owned(), "high".to_owned()][..])
        );
    }

    #[test]
    fn model_options_follow_the_currently_chosen_model() {
        let mut state = State::demo_scene("demo");
        assert!(state.displayed_model_has_options());
        let caps = state.displayed_model_capabilities().unwrap();
        assert!(caps.reasoning && caps.fast);
        state.choose_model("opencode-go".to_owned(), "qwen3-coder".to_owned());
        assert!(!state.displayed_model_has_options());
        assert!(state.displayed_model_capabilities().is_some());
        state.choose_model("opencode-go".to_owned(), "deepseek-v4-flash".to_owned());
        assert!(state.displayed_model_has_options());
    }

    #[test]
    fn session_info_updates_reasoning_fast_and_service_tier() {
        let mut state = State::demo_scene("demo");
        state.apply_session_info(&hermes_protocol::SessionInfoLite {
            model: Some("claude-sonnet-4.5".to_owned()),
            provider: Some("anthropic".to_owned()),
            reasoning_effort: Some("high".to_owned()),
            reasoning_effort_wire: Some("high".to_owned()),
            fast: Some(true),
            service_tier: Some("priority".to_owned()),
            ..hermes_protocol::SessionInfoLite::default()
        });
        assert_eq!(state.reasoning_effort, "high");
        assert_eq!(state.reasoning_effort_wire, "high");
        assert!(state.fast_mode);
        assert_eq!(state.service_tier, "priority");
    }

    #[test]
    fn stale_session_info_for_previous_session_does_not_overwrite_current_session() {
        let mut state = State::demo_scene("empty");
        state.sessions = demo_sessions();
        state.selected = Some("stored-b".to_owned());
        state.runtime_session = Some("rt-b".to_owned());
        state.session_revision = Some(7);
        state.apply_session_info(&hermes_protocol::SessionInfoLite {
            provider: Some("opencode-go".to_owned()),
            model: Some("model-b".to_owned()),
            reasoning_effort: Some("low".to_owned()),
            ..hermes_protocol::SessionInfoLite::default()
        });
        let view_seq = state.history_seq;
        let stale = || SessionInfoResult {
            id: "rt-a".to_owned(),
            stored_session_id: Some("stored-a".to_owned()),
            provider: Some("anthropic".to_owned()),
            model: Some("model-a".to_owned()),
            reasoning_effort: Some("high".to_owned()),
            revision: Some(99),
            execution_generation: Some(99),
            replay_epoch: Some("epoch-a".to_owned()),
            ..SessionInfoResult::default()
        };

        // Same view generation but the response belongs to another session: still ignored.
        state.apply_session_info_response("rt-a", view_seq, stale());
        assert_eq!(state.session_revision, Some(7));
        assert_eq!(
            state
                .active_model
                .as_ref()
                .map(|choice| choice.model.as_str()),
            Some("model-b")
        );
        assert_eq!(state.reasoning_effort, "low");
        assert!(state.replay_epoch.is_none());

        // After switching sessions, even a late response with an old sequence is discarded.
        state.history_seq = state.history_seq.wrapping_add(1);
        state.apply_session_info_response("rt-a", view_seq, stale());
        assert_eq!(state.session_revision, Some(7));
        assert_eq!(
            state
                .active_model
                .as_ref()
                .map(|choice| choice.model.as_str()),
            Some("model-b")
        );
    }

    #[test]
    fn model_options_cannot_open_while_a_turn_is_busy() {
        let mut state = State::demo_scene("streaming");
        state.toggle_model_options();
        assert!(!state.model_options_open);
    }

    #[test]
    fn composer_attachments_load_preview_formats_and_remove() {
        let mut state = State::demo_scene("empty");
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo-cat.png");
        state.add_attachment_paths(&[fixture]);
        assert_eq!(state.attachments.len(), 1);
        let attachment = &state.attachments[0];
        assert_eq!(attachment.kind, AttachmentKind::Image);
        assert!(!attachment.loading);
        assert!(attachment.bytes.is_some());
        assert!(state.media.contains(&attachment.preview_key()));
        assert!(!state.draft.text.trim().is_empty() || state.can_send());
        let id = attachment.id;
        let preview_key = attachment.preview_key();
        state.remove_attachment(id);
        assert!(state.attachments.is_empty());
        assert!(
            !state.media.contains(&preview_key),
            "removing an attachment must free its decoded preview"
        );

        state.add_attachment_bytes("notes.txt".to_owned(), b"hello".to_vec());
        assert_eq!(state.attachments[0].kind, AttachmentKind::File);
        assert!(state.can_send());
        state.add_pasted_image(vec![1, 2, 3]);
        assert_eq!(state.attachments.len(), 2);
        assert_eq!(state.attachments[1].kind, AttachmentKind::Image);
    }

    #[test]
    fn dropped_image_without_extension_is_sniffed_and_decoded() {
        let mut state = State::demo_scene("empty");
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/drop-image-no-ext-{}",
            std::process::id()
        ));
        std::fs::write(&path, include_bytes!("../../../fixtures/demo-cat.png")).unwrap();
        state.add_attachment_paths(std::slice::from_ref(&path));
        let _ = std::fs::remove_file(&path);
        assert_eq!(state.attachments.len(), 1);
        assert_eq!(state.attachments[0].kind, AttachmentKind::Image);
        let preview_key = state.attachments[0].preview_key();
        match state.media.get(&preview_key) {
            Some(crate::media::MediaEntry {
                status: crate::media::MediaStatus::Ready(image),
            }) => {
                let _ = image.wait();
            }
            _ => panic!("dropped image should register a decoded media preview"),
        }
        assert_eq!(
            image_upload_name(
                "Screenshot",
                include_bytes!("../../../fixtures/demo-cat.png")
            ),
            "Screenshot.png"
        );
        assert_eq!(
            image_upload_name(
                "photo.jpg",
                include_bytes!("../../../fixtures/demo-cat.png")
            ),
            "photo.png"
        );
        assert_eq!(
            image_upload_name("cat.png", include_bytes!("../../../fixtures/demo-cat.png")),
            "cat.png"
        );
    }

    #[test]
    fn queue_and_steer_while_busy_update_the_draft_and_note_in_demo() {
        let mut state = State::demo_scene("streaming");
        state.draft = TextEdit::new("late guidance");
        assert!(state.can_queue());
        assert!(state.can_steer());
        state.queue_current();
        assert!(state.draft.text.is_empty());
        assert!(state.note.as_deref().unwrap_or("").contains("queued"));

        state.draft = TextEdit::new("change course");
        state.steer_current();
        assert!(state.draft.text.is_empty());
        assert!(state.note.as_deref().unwrap_or("").contains("steered"));
    }

    #[test]
    fn editing_and_regenerating_the_latest_turn_rewrites_the_demo_transcript() {
        let mut state = State::demo_scene("demo");
        let initial = state.timeline.entries().len();
        assert!(initial >= 3);
        state.begin_edit(0);
        assert!(state.editing.is_some());
        assert_eq!(state.draft.text, state.timeline.entries()[0].text);
        state.draft = TextEdit::new("Updated question");
        state.send();
        assert!(state.editing.is_none());
        assert_eq!(state.timeline.entries().len(), 2);
        assert_eq!(state.timeline.entries()[0].text, "Updated question");
        assert_eq!(
            state.timeline.entries()[1].role,
            hermes_protocol::EntryRole::Assistant
        );

        // Regenerate drops the latest user+assistant pair and rebuilds them.
        let snapshot = state.timeline.entries()[0].text.clone();
        let assistant_index = state
            .timeline
            .entries()
            .iter()
            .rposition(|entry| entry.role == hermes_protocol::EntryRole::Assistant)
            .unwrap();
        state.regenerate_at(assistant_index);
        assert_eq!(state.timeline.entries().len(), 2);
        assert_eq!(state.timeline.entries()[0].text, snapshot);
    }

    #[test]
    fn background_process_notice_blocks_rewriting_an_earlier_human_prompt() {
        let mut state = State::demo_scene("empty");
        state.timeline.load_history(&[
            serde_json::from_value(json!({
                "role": "user", "text": "Run the check", "row_id": 1
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "content": "[IMPORTANT: Background process p finished (exit code 0).\nOutput:\nok]",
                "display_kind": "process_complete",
                "display_metadata": {"display_text": "Background Process Finished: check"},
                "row_id": 2
            }))
            .unwrap(),
            serde_json::from_value(json!({"role": "assistant", "text": "Done."})).unwrap(),
        ]);
        assert_eq!(state.timeline.last_editable_prompt_index(), None);

        state.begin_edit(0);
        assert!(state.editing.is_none(), "the older prompt is not editable");
        let before = state.timeline.entries().len();
        state.regenerate_at(2);
        assert_eq!(
            state.timeline.entries().len(),
            before,
            "regenerate must not rewrite the prompt before the notice"
        );
        state.undo_last_turn();
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or_default()
                .contains("background process")
        );
        assert_eq!(state.timeline.entries().len(), before);

        // A new human prompt after the notice starts a fresh editable turn.
        let mut timeline = state.timeline.clone();
        timeline.add_user_message("Next question", Some(5.0));
        assert_eq!(timeline.last_editable_prompt_index(), Some(3));
    }

    #[test]
    fn apply_preferences_restores_model_effort_and_fast_without_credentials() {
        let mut state = State::demo_scene("empty");
        state.apply_preferences(crate::preferences::Preferences {
            active_profile: None,
            default_profile: None,
            appearance: Some(true),
            preferred_model: Some(crate::preferences::PreferenceModel {
                provider: "opencode-go".to_owned(),
                provider_label: "OpenCode Go".to_owned(),
                model: "deepseek-v4-flash".to_owned(),
            }),
            reasoning_effort: Some("high".to_owned()),
            fast_mode: Some(true),
            tool_action_preview: crate::preferences::ToolActionPreview::Inline,
            auto_check: true,
            last_seen_version: Some("0.1.0".to_owned()),
            ..crate::preferences::Preferences::default()
        });
        assert_eq!(state.last_seen_version.as_deref(), Some("0.1.0"));
        assert_eq!(
            state
                .preferred_model
                .as_ref()
                .map(|model| model.model.as_str()),
            Some("deepseek-v4-flash")
        );
        assert_eq!(state.displayed_model().unwrap().model, "deepseek-v4-flash");
        assert_eq!(state.appearance, Some(true));
        assert_eq!(state.reasoning_effort, "high");
        assert!(state.fast_mode);
        assert_eq!(state.service_tier, "priority");
        assert_eq!(
            state.tool_action_preview_mode,
            crate::preferences::ToolActionPreview::Inline
        );
    }

    #[test]
    fn right_sidebar_tabs_track_images_and_close_back_to_agent_info() {
        let mut state = State::demo_scene("empty");
        assert!(state.left_sidebar_open());
        assert!(!state.right_sidebar_open());
        assert_eq!(state.right_sidebar_tabs(), [RightSidebarTab::Agent]);

        let first = state.add_right_sidebar_image("/tmp/cat.png");
        assert_eq!(first, 1);
        assert!(state.right_sidebar_open());
        assert_eq!(state.right_sidebar_active(), 1);
        assert_eq!(state.right_sidebar_tabs().len(), 2);

        // The same image focuses its existing tab instead of duplicating it.
        assert_eq!(state.add_right_sidebar_image("/tmp/cat.png"), 1);
        assert_eq!(state.right_sidebar_tabs().len(), 2);

        state.open_image_context_menu("/tmp/dog.png", "image-anchor");
        assert!(state.image_context_menu.is_some());
        assert!(state.show_context_image_in_sidebar());
        assert!(state.image_context_menu.is_none());
        assert_eq!(state.right_sidebar_tabs().len(), 3);
        assert_eq!(state.right_sidebar_active(), 2);
        state.select_right_sidebar_tab(1);
        assert_eq!(state.right_sidebar_active(), 1);

        assert!(state.close_right_sidebar_tab(2));
        assert_eq!(state.right_sidebar_tabs().len(), 2);
        assert_eq!(state.right_sidebar_active(), 1);
        // The persistent agent tab cannot be closed.
        assert!(!state.close_right_sidebar_tab(0));
        assert!(state.close_right_sidebar_tab(1));
        assert_eq!(state.right_sidebar_tabs(), [RightSidebarTab::Agent]);
        assert_eq!(state.right_sidebar_active(), 0);
        assert!(state.right_sidebar_open());

        state.toggle_right_sidebar();
        assert!(!state.right_sidebar_open());
        state.toggle_right_sidebar();
        assert!(state.right_sidebar_open());
        state.toggle_left_sidebar();
        assert!(!state.left_sidebar_open());
        state.toggle_left_sidebar();
        assert!(state.left_sidebar_open());

        assert_eq!(state.right_sidebar_width(), RIGHT_SIDEBAR_DEFAULT_WIDTH);
        assert!(state.set_right_sidebar_width(390.0));
        assert_eq!(state.right_sidebar_width(), 390.0);
        assert!(!state.set_right_sidebar_width(390.4));
        // No small fixed cap: the view limits the effective width from the main column minimum.
        assert!(state.set_right_sidebar_width(10_000.0));
        assert_eq!(state.right_sidebar_width(), 10_000.0);
        assert!(state.set_right_sidebar_width(1.0));
        assert_eq!(state.right_sidebar_width(), RIGHT_SIDEBAR_MIN_WIDTH);
    }

    #[test]
    fn navigating_while_busy_resets_the_active_turn_view() {
        let mut state = State::demo_scene("streaming");
        assert!(state.busy && state.can_stop);
        state.select_session("demo-audit");
        assert_eq!(state.selected.as_deref(), Some("demo-audit"));
        assert!(!state.busy);
        assert!(!state.can_stop);

        let mut state = State::demo_scene("approval");
        assert!(state.busy && state.pending_approval.is_some());
        state.new_chat();
        assert!(state.selected.is_none());
        assert!(!state.busy);
        assert!(state.pending_approval.is_none());

        let mut state = State::demo_scene("streaming");
        state.select_profile("research");
        assert_eq!(state.profile, "research");
        assert!(!state.busy);
        assert!(!state.can_stop);
    }

    #[test]
    fn profile_switching_resets_chat_and_tracks_the_selected_bot() {
        let mut state = State::demo_scene("demo");
        assert_eq!(state.profiles.len(), 3);
        assert_eq!(state.profile_label(), "Hermes");
        state.select_profile("research");
        assert_eq!(state.profile, "research");
        assert_eq!(state.profile_label(), "Research");
        assert!(state.selected.is_none());
        assert!(state.timeline.is_empty());
        assert!(state.note.as_deref().unwrap_or("").contains("Research"));
    }

    #[test]
    fn session_search_rename_archive_delete_and_slash_commands_work_in_demo() {
        let mut state = State::demo_scene("demo");
        assert_eq!(state.visible_sessions().len(), 3);
        state.session_search = TextEdit::new("reconnect");
        let visible = state.visible_sessions();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "demo-audit");
        state.session_search.clear();

        state.selected = Some("demo-rust".to_owned());
        state.begin_rename_session();
        assert!(state.rename_open);
        state.rename_draft = TextEdit::new("Renamed session");
        state.commit_rename_session();
        assert!(!state.rename_open);
        assert_eq!(state.title, "Renamed session");
        assert_eq!(
            state
                .sessions
                .iter()
                .find(|row| row.id == "demo-rust")
                .map(|row| row.title.as_str()),
            Some("Renamed session")
        );

        state.draft = TextEdit::new("/help");
        state.send();
        assert!(state.note.as_deref().unwrap_or("").contains("/compact"));

        state.draft = TextEdit::new("/rename Slash title");
        state.send();
        assert_eq!(state.title, "Slash title");

        state.draft = TextEdit::new("/undo");
        state.send();
        assert!(state.note.as_deref().unwrap_or("").contains("undone"));

        state.draft = TextEdit::new("/branch");
        state.send();
        assert!(state.note.as_deref().unwrap_or("").contains("branch"));

        state.archive_current();
        assert!(state.selected.is_none());
        assert!(state.timeline.is_empty());
        assert!(!state.sessions.iter().any(|row| row.id == "demo-rust"));

        state.selected = Some("demo-audit".to_owned());
        state.request_delete_current();
        assert_eq!(state.confirm_delete.as_deref(), Some("demo-audit"));
        state.confirm_delete_session();
        assert!(!state.sessions.iter().any(|row| row.id == "demo-audit"));
    }

    #[test]
    fn model_confirmation_can_be_cancelled_without_writing() {
        let mut state = State::demo_scene("empty");
        state.pending_model_confirmation = Some(ModelConfirmation {
            provider: "anthropic".to_owned(),
            provider_label: "Anthropic".to_owned(),
            model: "claude-opus-4.1".to_owned(),
            message: "This model is expensive.".to_owned(),
            token: "tok".to_owned(),
        });
        state.cancel_model_confirmation();
        assert!(state.pending_model_confirmation.is_none());
        assert!(state.active_model.is_none());
    }

    #[test]
    fn signin_scene_starts_required_and_validates_empty_fields_without_network() {
        let mut state = State::demo_scene("signin");
        assert_eq!(state.phase, Phase::SignInRequired);
        assert!(!state.can_send());
        assert!(state.sessions.is_empty());
        let form = state.sign_in.as_ref().expect("form present");
        assert_eq!(form.provider, "basic");
        assert!(!form.ready_to_submit());
        assert!(form.can_password());
        assert!(!form.uses_oauth());

        state.begin_sign_in();
        let form = state.sign_in.as_ref().expect("form stays open");
        assert!(
            form.error
                .as_deref()
                .unwrap_or("")
                .contains("both username and password")
        );
    }

    #[test]
    fn slash_commands_local_fallback_and_directive_mapping() {
        let mut state = State::new(Endpoint::default(), None);
        state.run_slash_command("/help");
        assert!(state.note.as_deref().unwrap_or("").contains("/compact"));

        let mut exec = State::new(Endpoint::default(), None);
        exec.phase = Phase::Ready;
        exec.apply_slash_result(SlashExecResult {
            kind: Some("exec".to_owned()),
            output: Some("gateway says hi".to_owned()),
            warning: Some("check this".to_owned()),
            ..SlashExecResult::default()
        });
        let texts: Vec<&str> = exec
            .timeline
            .entries()
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        assert!(texts.contains(&"gateway says hi"));
        assert!(texts.iter().any(|text| text.contains("check this")));

        exec.apply_slash_result(SlashExecResult {
            kind: Some("prefill".to_owned()),
            message: Some("/model anthropic".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(exec.draft.text, "/model anthropic");
        assert_eq!(exec.draft.focus, exec.draft.text.len());

        exec.draft.clear();
        exec.apply_slash_result(SlashExecResult {
            kind: Some("alias".to_owned()),
            target: Some("review my changes".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(exec.draft.text, "review my changes");
        assert!(
            exec.note
                .as_deref()
                .unwrap_or("")
                .contains("Alias expanded")
        );

        let mut send = State::demo_scene("empty");
        send.apply_slash_result(SlashExecResult {
            kind: Some("send".to_owned()),
            message: Some("hello from a command".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(send.timeline.entries().len(), 2);
        assert!(
            send.timeline.entries()[0]
                .text
                .contains("hello from a command")
        );
        assert!(send.draft.text.is_empty());

        assert_eq!(
            State::split_slash_command("/rename My title"),
            ("rename", Some("My title"))
        );
    }

    #[test]
    fn gateway_session_search_results_drive_visible_sessions_and_selection() {
        let mut state = State::demo_scene("demo");
        state.session_search = TextEdit::new("archive");
        let result = SessionSearchResult {
            results: vec![
                SessionSearchHit {
                    id: "old-remote-chat".to_owned(),
                    title: "Old archived chat".to_owned(),
                    snippet: "found in archive".to_owned(),
                    source: "cli".to_owned(),
                    model: "claude".to_owned(),
                    last_active: Some(123.0),
                    ..SessionSearchHit::default()
                },
                SessionSearchHit {
                    id: "old-remote-chat".to_owned(),
                    title: "Duplicate hit".to_owned(),
                    ..SessionSearchHit::default()
                },
            ],
            ..SessionSearchResult::default()
        };
        state.apply_session_search_result("archive".to_owned(), result);
        let visible = state.visible_sessions();
        assert_eq!(visible.len(), 1, "duplicate hits are deduped");
        assert_eq!(visible[0].id, "old-remote-chat");
        assert_eq!(visible[0].title, "Old archived chat");
        assert_eq!(visible[0].preview, "found in archive");

        // Selecting a result that was not in the loaded sidebar still opens it.
        state.select_session("old-remote-chat");
        assert_eq!(state.selected.as_deref(), Some("old-remote-chat"));
        assert_eq!(state.title, "Old archived chat");

        // A different query falls back to the local filter until the gateway answers.
        state.session_search = TextEdit::new("reconnect");
        let local = state.visible_sessions();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].id, "demo-audit");
    }

    #[test]
    fn gateway_session_search_results_show_for_uppercase_queries() {
        let mut state = State::demo_scene("demo");
        state.session_search = TextEdit::new("  Deploy  ");
        let result = SessionSearchResult {
            results: vec![SessionSearchHit {
                id: "remote-deploy-chat".to_owned(),
                title: "Deploy checklist".to_owned(),
                snippet: "Deploy notes".to_owned(),
                source: "cli".to_owned(),
                model: "claude".to_owned(),
                last_active: Some(321.0),
                ..SessionSearchHit::default()
            }],
            ..SessionSearchResult::default()
        };
        state.apply_session_search_result("Deploy".to_owned(), result);
        let visible = state.visible_sessions();
        assert_eq!(
            visible.len(),
            1,
            "remote hits must show for mixed-case input"
        );
        assert_eq!(visible[0].id, "remote-deploy-chat");

        // The local filter still matches case-insensitively when no remote answer applies.
        state.session_search = TextEdit::new("RECONNECT");
        let local = state.visible_sessions();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].id, "demo-audit");
    }

    #[test]
    fn transcript_search_finds_hits_and_cycles_next_previous() {
        let mut state = State::new(Endpoint::default(), None);
        state.timeline.add_user_message("Hello Rune", None);
        state.timeline.push_notice("another HELLO notice");
        state.timeline.push_notice("unrelated");
        state.open_transcript_search();
        assert!(state.transcript_search_open);
        state.transcript_search = TextEdit::new("hello");
        state.transcript_search_changed();
        assert_eq!(state.transcript_search_hits, vec![0, 1]);
        assert_eq!(state.transcript_search_index, 0);
        state.transcript_search_next(1);
        assert_eq!(state.transcript_search_index, 1);
        state.transcript_search_next(1);
        assert_eq!(state.transcript_search_index, 0);
        state.transcript_search_next(-1);
        assert_eq!(state.transcript_search_index, 1);
        state.transcript_search = TextEdit::new("żółw");
        state.transcript_search_changed();
        assert!(state.transcript_search_hits.is_empty());
        state.transcript_search_next(1);
        assert_eq!(state.transcript_search_index, 0);
        state.close_transcript_search();
        assert!(!state.transcript_search_open);
        assert!(state.transcript_search.text.is_empty());
        assert!(state.transcript_search_hits.is_empty());
    }

    #[test]
    fn sidebar_search_prefers_rpc_and_falls_back_to_rest_then_local() {
        let rpc_result = SessionSearchResult {
            results: vec![SessionSearchHit {
                id: "rpc-session".to_owned(),
                title: "From RPC".to_owned(),
                ..SessionSearchHit::default()
            }],
            ..SessionSearchResult::default()
        };
        let mut rest_called = false;
        let outcome = resolve_session_search(&Ok(rpc_result), || {
            rest_called = true;
            Ok(SessionSearchResult::default())
        });
        assert!(!rest_called, "REST is skipped when RPC succeeds");
        match outcome {
            SessionSearchOutcome::Results(result) => {
                assert_eq!(result.results[0].id, "rpc-session");
            }
            other => panic!("expected RPC results, got {other:?}"),
        }

        let rpc_missing: Result<SessionSearchResult, ProtocolError> =
            Err(ProtocolError::rpc(-32601, "Method not found", None));
        let outcome = resolve_session_search(&rpc_missing, || {
            Ok(SessionSearchResult {
                results: vec![SessionSearchHit {
                    id: "rest-session".to_owned(),
                    title: "From REST".to_owned(),
                    ..SessionSearchHit::default()
                }],
                ..SessionSearchResult::default()
            })
        });
        match outcome {
            SessionSearchOutcome::Results(result) => {
                assert_eq!(result.results[0].id, "rest-session");
            }
            other => panic!("expected REST results, got {other:?}"),
        }

        // Only a missing RPC method may fall back to REST; a real RPC failure is shown as-is
        // even when the REST route also answers 404/unsupported.
        let rpc_server_error: Result<SessionSearchResult, ProtocolError> =
            Err(ProtocolError::rpc(-32000, "search backend failed", None));
        let mut rest_called = false;
        let outcome = resolve_session_search(&rpc_server_error, || {
            rest_called = true;
            Err(ProtocolError::Rejected(
                "This gateway does not provide session search (HTTP 404): nope".to_owned(),
            ))
        });
        assert!(!rest_called, "non-missing RPC errors must not hit REST");
        match outcome {
            SessionSearchOutcome::Failed(error) => {
                assert!(error.to_string().contains("-32000"));
                assert!(error.to_string().contains("search backend failed"));
            }
            other => panic!("expected the RPC error to stay visible, got {other:?}"),
        }

        // Missing RPC method + unavailable REST falls back locally.
        let rpc_missing: Result<SessionSearchResult, ProtocolError> =
            Err(ProtocolError::rpc(-32601, "Method not found", None));
        let outcome = resolve_session_search(&rpc_missing, || {
            Err(ProtocolError::Rejected(
                "This gateway does not provide session search (HTTP 404): nope".to_owned(),
            ))
        });
        assert!(matches!(outcome, SessionSearchOutcome::LocalFallback));

        // Missing RPC method + transient REST failure is visible.
        let rpc_missing: Result<SessionSearchResult, ProtocolError> =
            Err(ProtocolError::rpc(-32601, "Method not found", None));
        let outcome = resolve_session_search(&rpc_missing, || {
            Err(ProtocolError::Transport(
                "Remote session search is temporarily unavailable (HTTP 503)".to_owned(),
            ))
        });
        match outcome {
            SessionSearchOutcome::Failed(error) => {
                assert!(error.to_string().contains("503"));
            }
            other => panic!("expected a visible REST error, got {other:?}"),
        }
    }

    #[test]
    fn local_transcript_export_renders_markdown_and_writes_a_file() {
        let mut state = State::demo_scene("empty");
        state.selected = Some("demo-rust".to_owned());
        state.title = "Deploy / Rollback?".to_owned();
        state.timeline = Timeline::new();
        state.timeline.add_user_message("Hello **Rune**", None);
        state.timeline.push_notice("Done.");
        assert_eq!(state.suggested_export_filename(), "Deploy-Rollback.md");
        let markdown = state.transcript_markdown();
        assert!(markdown.starts_with("# Deploy / Rollback?\n"));
        assert!(markdown.contains("## User\n\nHello **Rune**"));
        assert!(markdown.contains("## System\n\nDone."));
        let fallback = state.fallback_session_export();
        assert_eq!(fallback.format, "markdown");
        assert_eq!(fallback.filename, "Deploy-Rollback.md");
        assert_eq!(fallback.content, markdown);

        let path =
            std::env::temp_dir().join(format!("hermes-rune-export-{}.md", std::process::id()));
        state.export_session_to_path(&path);
        assert!(
            state.error.is_none(),
            "unexpected export error: {:?}",
            state.error
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), markdown);
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Transcript exported to")
        );
        let _ = std::fs::remove_file(&path);

        let invalid = std::env::temp_dir().join("hermes-rune-export-missing-dir/file.md");
        state.export_session_to_path(&invalid);
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Could not save transcript")
        );
    }

    #[test]
    fn export_fallback_uses_the_transcript_from_the_started_session() {
        let mut state = State::demo_scene("empty");
        state.selected = Some("session-a".to_owned());
        state.title = "Session A".to_owned();
        state.timeline = Timeline::new();
        state.timeline.add_user_message("Message from A", None);
        let fallback = state.fallback_session_export();
        assert!(fallback.content.contains("Message from A"));

        // User switches to B before the gateway answers that session.export is missing.
        state.selected = Some("session-b".to_owned());
        state.title = "Session B".to_owned();
        state.timeline = Timeline::new();
        state.timeline.add_user_message("Message from B", None);

        let resolved = resolve_session_export_result(
            Err(ProtocolError::rpc(-32601, "Method not found", None)),
            fallback,
        )
        .expect("missing export falls back to snapshot");
        assert!(resolved.content.contains("Message from A"));
        assert!(!resolved.content.contains("Message from B"));
        assert_eq!(resolved.filename, "Session-A.md");

        let path = std::env::temp_dir().join(format!(
            "hermes-rune-export-switch-{}.md",
            std::process::id()
        ));
        assert_eq!(save_session_export_file(&path, Ok(resolved)), Ok(()));
        let written = std::fs::read_to_string(&path).expect("export file written");
        assert!(written.contains("Message from A"));
        assert!(!written.contains("Message from B"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn completion_token_detection_handles_slash_at_line_and_boundaries() {
        assert_eq!(
            detect_completion_token("/he", 3),
            Some((CompletionTrigger::Slash, "/he".to_owned(), 0, 3))
        );
        assert_eq!(
            detect_completion_token("/personality alic", 17),
            Some((
                CompletionTrigger::Slash,
                "/personality alic".to_owned(),
                0,
                17
            ))
        );
        assert_eq!(
            detect_completion_token("hello @fi", 9),
            Some((CompletionTrigger::At, "@fi".to_owned(), 6, 9))
        );
        assert_eq!(detect_completion_token("email@host", 10), None);
        assert_eq!(
            detect_completion_token("line1\n  /he", 11),
            Some((CompletionTrigger::Slash, "/he".to_owned(), 8, 11))
        );
        assert_eq!(detect_completion_token("hello", 5), None);
        assert_eq!(
            detect_completion_token("/hé", 4),
            Some((CompletionTrigger::Slash, "/hé".to_owned(), 0, 4))
        );
        // Multi-byte token and a cursor inside a code point stay on a char boundary.
        let (_, query, _, end) = detect_completion_token("/é", 3).expect("slash token");
        assert_eq!(query, "/é");
        assert_eq!(end, 3);
        let (_, query, _, end) = detect_completion_token("/é", 2).expect("slash token");
        assert_eq!(query, "/");
        assert_eq!(end, 1);
    }

    #[test]
    fn completion_refresh_does_not_stick_loading_when_token_is_unchanged() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.draft = TextEdit::new("/he");
        state.draft.set_caret(3);
        state.completion = ComposerCompletion {
            open: true,
            trigger: Some(CompletionTrigger::Slash),
            query: "/he".to_owned(),
            token_start: 0,
            token_end: 3,
            loading: true,
            ..ComposerCompletion::default()
        };
        // A selection callback with no token change invalidates the in-flight request and
        // schedules another refresh; it must not leave the popover stuck on Loading.
        state.schedule_completion_refresh();
        assert!(
            !state.completion.loading,
            "refresh after an invalidated in-flight request must issue a new attempt"
        );
    }

    #[test]
    fn demo_completion_slash_at_history_and_selection_navigation() {
        let mut state = State::demo_scene("empty");
        state.draft = TextEdit::new("/he");
        state.draft.set_caret(3);
        state.refresh_completions();
        assert!(state.completion.open);
        assert_eq!(state.completion.trigger, Some(CompletionTrigger::Slash));
        assert!(
            state
                .completion
                .items
                .iter()
                .any(|item| item.text == "/help")
        );
        assert!(
            state
                .completion
                .items
                .iter()
                .all(|item| item.text.starts_with("/he"))
        );
        assert!(state.completion_accept_selected());
        assert_eq!(state.draft.text, "/help");
        assert!(!state.completion.open);

        let mut at = State::demo_scene("empty");
        at.draft = TextEdit::new("look at @fi");
        at.draft.set_caret(at.draft.text.len());
        at.refresh_completions();
        assert_eq!(at.completion.trigger, Some(CompletionTrigger::At));
        assert_eq!(at.completion.items[0].text, "@file:src/main.rs");
        assert!(at.completion_accept_selected());
        assert_eq!(at.draft.text, "look at @file:src/main.rs");

        let mut history = State::demo_scene("empty");
        assert!(history.prompt_history.len() >= 2);
        history.open_history_completions();
        assert_eq!(history.completion.trigger, Some(CompletionTrigger::History));
        history.completion_move(1);
        let expected = history.completion.items[1].text.clone();
        assert!(history.completion_accept_selected());
        assert_eq!(history.draft.text, expected);

        let mut nav = State::demo_scene("empty");
        nav.draft = TextEdit::new("/");
        nav.draft.set_caret(1);
        nav.refresh_completions();
        let len = nav.completion.items.len();
        assert!(len >= 3);
        nav.completion_move(-1);
        assert_eq!(nav.completion.selected, len - 1);
        nav.completion_move(1);
        assert_eq!(nav.completion.selected, 0);
    }

    #[test]
    fn completion_accepts_argument_replace_from_and_local_fallback_items() {
        let mut state = State::demo_scene("empty");
        let query = "/personality alic";
        state.draft = TextEdit::new(query);
        state.draft.set_caret(query.len());
        state.completion = ComposerCompletion {
            open: true,
            trigger: Some(CompletionTrigger::Slash),
            query: query.to_owned(),
            items: vec![CompletionItem {
                text: "alice".to_owned(),
                display: "Alice".to_owned(),
                meta: "personality".to_owned(),
                kind: Some("command".to_owned()),
            }],
            selected: 0,
            replace_from: Some(13),
            loading: false,
            error: None,
            token_start: 0,
            token_end: query.len(),
        };
        assert!(state.completion_accept_selected());
        assert_eq!(state.draft.text, "/personality alice");

        let items = local_slash_items("/re", None);
        let names: Vec<&str> = items.iter().map(|item| item.text.as_str()).collect();
        assert!(names.contains(&"/rename"));
        assert!(names.contains(&"/retry"));
        assert!(!names.contains(&"/help"));

        let mut fallback = State::live_state_for_tests();
        fallback.completion = ComposerCompletion {
            open: true,
            trigger: Some(CompletionTrigger::Slash),
            query: "/he".to_owned(),
            loading: true,
            ..ComposerCompletion::default()
        };
        let items = local_slash_items("/he", fallback.command_catalog.as_ref());
        fallback.apply_completion_result(items, None, None);
        assert!(!fallback.completion.loading);
        assert_eq!(fallback.completion.items[0].text, "/help");
        assert!(fallback.completion.error.is_none());
    }

    #[test]
    fn reauth_required_keeps_the_selected_chat_and_transcript_for_resume() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.runtime_session = Some("rt-1".to_owned());
        state.timeline.add_user_message("Hello before expiry", None);
        state.busy = true;
        state.can_stop = true;
        let entries_before = state.timeline.entries().len();
        let info = RemoteAuthInfo {
            base_url: "https://gw.example".to_owned(),
            display_host: "gw.example".to_owned(),
            auth_required: true,
            auth_flows: vec!["native_pkce".to_owned()],
            providers: vec![AuthProvider {
                name: "nous".to_owned(),
                display_name: "Nous Portal".to_owned(),
                supports_password: false,
                supports_oauth: true,
                login_url: None,
                description: String::new(),
            }],
        };
        state.enter_reauth_required(
            "https://gw.example".to_owned(),
            info,
            "OAuth token refresh refused".to_owned(),
        );
        assert_eq!(state.phase, Phase::SignInRequired);
        let form = state.sign_in.as_ref().expect("reauth card opens");
        assert!(form.reauth);
        assert!(form.uses_oauth());
        assert_eq!(
            form.reauth_message.as_deref(),
            Some("OAuth token refresh refused")
        );
        assert_eq!(state.selected.as_deref(), Some("stored-1"));
        assert!(
            state.pending_resume,
            "selected session must reattach after reauth"
        );
        assert!(!state.busy && !state.can_stop);
        assert_eq!(state.timeline.entries().len(), entries_before);
        assert_eq!(state.timeline.entries()[0].text, "Hello before expiry");
        assert!(state.error.is_none());
    }

    #[test]
    fn reauth_without_any_interactive_provider_falls_back_to_disconnected() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        let info = RemoteAuthInfo {
            base_url: "https://gw.example".to_owned(),
            display_host: "gw.example".to_owned(),
            auth_required: true,
            auth_flows: Vec::new(),
            providers: Vec::new(),
        };
        state.enter_reauth_required(
            "https://gw.example".to_owned(),
            info,
            "sign-in expired".to_owned(),
        );
        assert_eq!(state.phase, Phase::Disconnected);
        assert!(state.sign_in.is_none());
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("no longer valid")
        );
    }

    #[test]
    fn connection_headers_apply_in_memory_to_remote_and_reject_invalid_lines() {
        let mut state = State::new(
            Endpoint::Remote {
                url: "https://gw.example".to_owned(),
                token: Some("token".to_owned()),
                headers: BTreeMap::new(),
            },
            None,
        );
        state.connection_headers_draft =
            TextEdit::new("CF-Access-Client-Id: cf-id\nCF-Access-Client-Secret: cf-secret");
        state.apply_connection_headers();
        assert!(
            state.connection_headers_error.is_none(),
            "unexpected error: {:?}",
            state.connection_headers_error
        );
        match &state.endpoint {
            Endpoint::Remote { headers, .. } => {
                assert_eq!(
                    headers.get("CF-Access-Client-Id").map(String::as_str),
                    Some("cf-id")
                );
                assert_eq!(
                    headers.get("CF-Access-Client-Secret").map(String::as_str),
                    Some("cf-secret")
                );
            }
            other => panic!("unexpected endpoint: {other:?}"),
        }
        assert!(state.note.as_deref().unwrap_or("").contains("Applied 2"));
        assert!(!state.connection_headers_draft.text.contains("cf-secret"));
        assert!(state.connection_headers_draft.text.contains("••••"));

        state.connection_headers_draft = TextEdit::new("Bad Header: value");
        state.apply_connection_headers();
        assert!(
            state
                .connection_headers_error
                .as_deref()
                .unwrap_or("")
                .contains("invalid name")
        );
        match &state.endpoint {
            Endpoint::Remote { headers, .. } => {
                assert_eq!(
                    headers.len(),
                    2,
                    "invalid edit must not replace stored headers"
                );
            }
            _ => unreachable!(),
        }

        // A malformed line must not echo values into the error message.
        let secret = "super-secret-token-value";
        state.connection_headers_draft =
            TextEdit::new("CF-Access-Client-Id: super\tsecret".to_owned());
        state.apply_connection_headers();
        let error = state
            .connection_headers_error
            .as_deref()
            .expect("control character rejected");
        assert!(error.contains("CF-Access-Client-Id"));
        assert!(
            !error.contains("super") && !error.contains("secret"),
            "error leaked header value: {error}"
        );
        state.connection_headers_error = None;
        state.connection_headers_draft = TextEdit::new(format!("{secret}-without-colon"));
        state.apply_connection_headers();
        let error = state
            .connection_headers_error
            .as_deref()
            .expect("missing colon rejected");
        assert!(
            !error.contains(secret),
            "error leaked header value: {error}"
        );

        let mut local = State::new(Endpoint::LocalAttach { hermes_bin: None }, None);
        local.connection_headers_draft = TextEdit::new("X-Test: 1");
        local.apply_connection_headers();
        assert!(
            local
                .connection_headers_error
                .as_deref()
                .unwrap_or("")
                .contains("remote gateways only")
        );
    }

    #[test]
    fn connection_headers_draft_syncs_from_the_endpoint_and_redacts_in_debug() {
        let mut headers = BTreeMap::new();
        headers.insert("CF-Access-Client-Id".to_owned(), "cf-id".to_owned());
        headers.insert("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned());
        let endpoint = Endpoint::Remote {
            url: "https://gw.example".to_owned(),
            token: None,
            headers,
        };
        let debug = format!("{endpoint:?}");
        assert!(debug.contains("<2 headers>"));
        assert!(!debug.contains("cf-secret"));
        let mut state = State::new(endpoint, None);
        state.set_settings_section(SettingsSection::Connection);
        assert!(state.connection_headers_draft.text.contains("••••"));
        assert!(!state.connection_headers_draft.text.contains("cf-secret"));
        assert!(!state.connection_headers_draft.text.contains("cf-id"));
        assert_eq!(state.endpoint_headers().len(), 2);

        // Keep one masked line and rewrite the other.
        state.connection_headers_draft =
            TextEdit::new("CF-Access-Client-Id: ••••\nCF-Access-Client-Secret: rotated-secret");
        state.apply_connection_headers();
        assert!(
            state.connection_headers_error.is_none(),
            "unexpected error: {:?}",
            state.connection_headers_error
        );
        match &state.endpoint {
            Endpoint::Remote { headers, .. } => {
                assert_eq!(
                    headers.get("CF-Access-Client-Id").map(String::as_str),
                    Some("cf-id"),
                    "unchanged masked line keeps its stored value"
                );
                assert_eq!(
                    headers.get("CF-Access-Client-Secret").map(String::as_str),
                    Some("rotated-secret")
                );
            }
            other => panic!("unexpected endpoint: {other:?}"),
        }
        assert!(
            !state
                .connection_headers_draft
                .text
                .contains("rotated-secret")
        );
        assert!(!state.connection_headers_draft.text.contains("cf-id"));
        assert!(state.connection_headers_draft.text.contains("••••"));
    }

    #[test]
    fn signin_oauth_scene_exposes_oauth_provider_and_preview_error() {
        let mut state = State::demo_scene("signin-oauth");
        assert_eq!(state.phase, Phase::SignInRequired);
        let form = state.sign_in.as_ref().expect("form present");
        assert!(form.uses_oauth());
        assert!(!form.can_password());
        assert!(form.supports_native_oauth());
        assert_eq!(form.oauth_provider_label(), "Nous Portal");

        state.begin_oauth_sign_in();
        let form = state.sign_in.as_ref().expect("form stays open");
        assert!(
            form.error
                .as_deref()
                .unwrap_or("")
                .contains("static preview"),
            "unexpected error: {:?}",
            form.error
        );
    }

    #[test]
    fn oauth_attempt_current_requires_same_uncancelled_handle_and_generation() {
        let mut state = State::demo_scene("signin-oauth");
        let first = Arc::new(AtomicBool::new(false));
        let second = Arc::new(AtomicBool::new(false));
        state.sign_in.as_mut().unwrap().oauth_cancel = Some(first.clone());
        let generation = state.connect_gen;
        assert!(oauth_attempt_current(&state, generation, &first));
        assert!(!oauth_attempt_current(&state, generation, &second));
        assert!(!oauth_attempt_current(&state, generation + 1, &first));
        first.store(true, Ordering::Release);
        assert!(!oauth_attempt_current(&state, generation, &first));
        first.store(false, Ordering::Release);
        state.sign_in.as_mut().unwrap().oauth_cancel = Some(second.clone());
        assert!(!oauth_attempt_current(&state, generation, &first));
        assert!(oauth_attempt_current(&state, generation, &second));
    }

    #[test]
    fn operational_module_selection_demo_and_redaction() {
        let mut state = State::demo_scene("empty");
        state.select_operations_module(OperationalModule::Starmap);
        assert_eq!(state.operations_module, OperationalModule::Starmap);
        assert!(state.operations_data.is_some());
        assert!(state.operations_error.is_none());

        let mut value = json!({
            "session": {"api_key": "secret-1", "title": "Visible"},
            "items": [{"refresh_token": "secret-2", "name": "cron"}],
            "safe": "ok"
        });
        super::redact_operation_value(&mut value);
        assert_eq!(value["session"]["api_key"], "••••");
        assert_eq!(value["items"][0]["refresh_token"], "••••");
        assert_eq!(value["session"]["title"], "Visible");
        assert_eq!(value["items"][0]["name"], "cron");
        assert_eq!(value["safe"], "ok");
        assert!(!value.to_string().contains("secret-1"));
        assert!(!value.to_string().contains("secret-2"));
    }

    #[test]
    fn cloud_region_preference_normalizes_and_updates_open_signin() {
        let mut state = State::demo_scene("signin-oauth");
        state.set_signin_cloud_region("nous-portal");
        assert_eq!(state.cloud_region, "nous_portal");
        assert_eq!(state.sign_in.as_ref().unwrap().cloud_region, "nous_portal");
        state.set_signin_cloud_region("bogus");
        assert_eq!(state.cloud_region, "gateway");
        assert_eq!(state.sign_in.as_ref().unwrap().cloud_region, "gateway");
        state.apply_preferences(crate::preferences::Preferences {
            cloud_region: "nous_portal".to_owned(),
            ..crate::preferences::Preferences::default()
        });
        assert_eq!(state.cloud_region, "nous_portal");

        // An in-flight device login cannot silently switch endpoints.
        let mut busy = State::demo_scene("signin-oauth");
        busy.sign_in.as_mut().unwrap().submitting = true;
        busy.set_signin_cloud_region("nous_portal");
        assert_eq!(busy.cloud_region, "gateway");
        assert_eq!(busy.sign_in.as_ref().unwrap().cloud_region, "gateway");
    }

    #[test]
    fn oauth_authorize_launch_surfaces_browser_header_limitation() {
        let mut state = State::demo_scene("signin-oauth");
        let form = state.sign_in.as_mut().expect("form present");
        apply_oauth_authorize_launch(
            form,
            hermes_protocol::NativeAuthorizeLaunch {
                url: "https://idp.example/login?state=s".to_owned(),
                resolved_redirect: true,
                browser_limitation: None,
            },
        );
        assert_eq!(
            form.oauth_url.as_deref(),
            Some("https://idp.example/login?state=s")
        );
        assert!(form.error.is_none());

        apply_oauth_authorize_launch(
            form,
            hermes_protocol::NativeAuthorizeLaunch {
                url: "https://gateway.example/hermes/auth/native/authorize?state=s".to_owned(),
                resolved_redirect: false,
                browser_limitation: Some(
                    "browsers cannot attach custom connection headers; sign in with Hermes Desktop"
                        .to_owned(),
                ),
            },
        );
        assert_eq!(
            form.oauth_url.as_deref(),
            Some("https://gateway.example/hermes/auth/native/authorize?state=s")
        );
        assert!(
            form.error
                .as_deref()
                .unwrap_or("")
                .contains("Hermes Desktop")
        );

        apply_oauth_authorize_launch(
            form,
            hermes_protocol::NativeAuthorizeLaunch {
                url: "https://idp.example/login?state=s2".to_owned(),
                resolved_redirect: true,
                browser_limitation: None,
            },
        );
        assert!(
            form.error.is_none(),
            "a later resolved launch must clear an old browser limitation"
        );
    }

    #[test]
    fn cancel_oauth_sign_in_sets_cancelled_note() {
        let mut state = State::demo_scene("signin-oauth");
        let flag = Arc::new(AtomicBool::new(false));
        {
            let form = state.sign_in.as_mut().expect("form present");
            form.submitting = true;
            form.oauth_url = Some("https://example.test/auth".to_owned());
            form.oauth_cancel = Some(flag.clone());
        }
        state.cancel_oauth_sign_in();
        let form = state.sign_in.as_ref().expect("form present");
        assert!(flag.load(Ordering::Acquire));
        assert!(!form.submitting);
        assert!(form.oauth_url.is_none());
        assert!(form.oauth_cancel.is_none());
        assert_eq!(state.note.as_deref(), Some("Sign-in cancelled."));
    }

    #[test]
    fn demo_scenes_are_self_contained_and_never_need_a_gateway() {
        let demo = State::demo_scene("demo");
        assert!(demo.demo);
        assert_eq!(demo.phase, Phase::Ready);
        assert!(demo.sessions.len() >= 3);
        assert!(!demo.timeline.entries().is_empty());
        assert!(!demo.timeline.is_streaming());
        assert!(demo.can_send());

        let approval = State::demo_scene("approval");
        assert!(approval.pending_approval.is_some());
        assert!(approval.busy && approval.can_stop);

        let streaming = State::demo_scene("streaming");
        assert!(streaming.timeline.is_streaming());
        assert!(streaming.can_stop);
    }

    #[test]
    fn new_chat_clears_a_finished_conversation_without_network() {
        let mut state = State::demo_scene("demo");
        state.new_chat();
        assert!(state.selected.is_none());
        assert!(state.timeline.is_empty());
        assert_eq!(state.title, "New chat");
        assert!(state.draft.text.is_empty());
    }

    #[test]
    fn demo_send_adds_a_user_turn_and_a_local_reply_then_clears_the_draft() {
        let mut state = State::demo_scene("empty");
        state.draft = TextEdit::new("Hello **Rune**");
        state.send();
        assert!(state.draft.text.is_empty());
        let roles: Vec<hermes_protocol::EntryRole> =
            state.timeline.entries().iter().map(|e| e.role).collect();
        assert_eq!(
            roles,
            [
                hermes_protocol::EntryRole::User,
                hermes_protocol::EntryRole::Assistant
            ]
        );
        assert!(state.timeline.entries()[1].text.contains("demo reply"));
    }

    #[test]
    fn approval_response_consumes_the_card_in_demo_mode() {
        let mut state = State::demo_scene("approval");
        state.respond_approval("once");
        assert!(state.pending_approval.is_none());
        assert!(state.note.as_deref().unwrap_or("").contains("once"));
    }

    #[test]
    fn clarify_demo_card_answers_from_a_choice_and_records_it() {
        let mut state = State::demo_scene("clarify");
        assert!(state.pending_clarify.is_some());
        state.clarify_select_choice("demo-clarify", "staging gateway");
        assert!(
            state
                .pending_clarify
                .as_ref()
                .is_some_and(|pending| pending.is_selected("demo-clarify", "staging gateway"))
        );
        state.submit_clarify();
        assert!(state.pending_clarify.is_none());
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("staging gateway"))
        );
        assert!(state.note.as_deref().unwrap_or("").contains("Demo"));
    }

    #[test]
    fn clarify_demo_card_accepts_typed_answer_override_and_skip() {
        let mut state = State::demo_scene("clarify");
        let key = state
            .pending_clarify
            .as_ref()
            .expect("clarify card")
            .draft_key("demo-clarify");
        state.clarify_draft_mut(&key).insert("custom answer");
        state.submit_clarify();
        assert!(state.pending_clarify.is_none());
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("custom answer"))
        );

        let mut skipped = State::demo_scene("clarify");
        skipped.skip_clarify();
        assert!(skipped.pending_clarify.is_none());
        assert!(
            skipped
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("Clarify skipped"))
        );
    }

    #[test]
    fn canonical_clarify_opens_a_card_instead_of_auto_skipping_and_settles() {
        let mut state = live_state("rt-1", 2);
        state.handle_event(GatewayEvent {
            kind: "clarify.request".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            payload: json!({
                "kind": "clarify",
                "prompt_id": "prompt-c1",
                "execution_generation": 2,
                "question": "Which target?",
                "choices": ["staging", "prod"],
                "multi_select": false
            }),
            ..GatewayEvent::default()
        });
        let pending = state
            .pending_clarify
            .as_ref()
            .expect("clarify card opens without auto-skip");
        assert_eq!(pending.prompt_id, "prompt-c1");
        assert_eq!(pending.questions.len(), 1);
        assert_eq!(pending.questions[0].qid, "prompt-c1");
        assert_eq!(pending.questions[0].choices, ["staging", "prod"]);
        assert!(!pending.batch);
        assert!(state.note.is_none());

        state.clarify_select_choice("prompt-c1", "prod");
        assert!(
            state
                .pending_clarify
                .as_ref()
                .is_some_and(|pending| pending.is_selected("prompt-c1", "prod"))
        );

        // Without a live client the answer is not silently dropped: the card is restored.
        state.submit_clarify();
        assert!(state.pending_clarify.is_some());
        assert!(
            state
                .pending_clarify
                .as_ref()
                .unwrap()
                .is_selected("prompt-c1", "prod")
        );

        state.handle_event(GatewayEvent {
            kind: "clarify.settled".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"prompt_id": "prompt-c1", "kind": "clarify"}),
            ..GatewayEvent::default()
        });
        assert!(state.pending_clarify.is_none());
    }

    #[test]
    fn clarify_requests_queue_behind_the_open_question_and_batch_restores_locks() {
        let mut state = live_state("rt-1", 3);
        let clarify = |prompt_id: &str, question: &str| GatewayEvent {
            kind: "clarify.request".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({
                "kind": "clarify",
                "prompt_id": prompt_id,
                "execution_generation": 3,
                "question": question,
                "choices": ["a", "b"]
            }),
            ..GatewayEvent::default()
        };
        state.handle_event(clarify("first", "First?"));
        state.handle_event(clarify("second", "Second?"));
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("first")
        );
        state.handle_event(GatewayEvent {
            kind: "clarify.settled".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"prompt_id": "first"}),
            ..GatewayEvent::default()
        });
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("second")
        );

        let batch_prompt: ClarifyPrompt = serde_json::from_value(json!({
            "kind": "clarify",
            "prompt_id": "batch-1",
            "execution_generation": 3,
            "questions": [
                {"qid": "q1", "question": "Target?", "choices": ["staging", "prod"], "multi_select": false},
                {"qid": "q2", "question": "Modes?", "choices": ["read", "write"], "multi_select": true}
            ],
            "answers": {"q1": "staging"}
        }))
        .expect("batch prompt parses");
        let pending = PendingClarify::new(
            ClarifyReply::Canonical {
                prompt_id: "batch-1".to_owned(),
                execution_generation: 3,
                runtime: "rt-1".to_owned(),
            },
            batch_prompt,
        );
        assert!(pending.batch);
        assert_eq!(pending.questions.len(), 2);
        assert!(pending.is_selected("q1", "staging"));
        assert!(!pending.is_selected("q2", "read"));
    }

    fn clarify_event(prompt_id: &str, question: &str) -> GatewayEvent {
        GatewayEvent {
            kind: "clarify.request".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({
                "kind": "clarify",
                "prompt_id": prompt_id,
                "execution_generation": 3,
                "question": question,
                "choices": ["a", "b"]
            }),
            ..GatewayEvent::default()
        }
    }

    #[test]
    fn clarify_failed_answer_only_restores_in_the_originating_session() {
        let mut state = live_state("rt-1", 3);
        state.selected = Some("stored-1".to_owned());
        state.handle_event(clarify_event("c1", "First?"));
        let pending = state.pending_clarify.take().expect("clarify pending");
        let connection_generation = state.connect_gen;

        // A failure in the same session restores the card with the error.
        state.apply_clarify_answer_outcome(
            "rt-1",
            Some("stored-1"),
            connection_generation,
            pending.clone(),
            false,
            Err(ProtocolError::Transport("timeout".to_owned())),
        );
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("c1")
        );
        assert!(
            state
                .pending_clarify
                .as_ref()
                .and_then(|p| p.error.as_deref())
                .is_some_and(|error| error.contains("not delivered"))
        );

        // A late failure after switching to another session is dropped.
        let pending = state.pending_clarify.take().expect("clarify pending");
        state.runtime_session = Some("rt-2".to_owned());
        state.selected = Some("stored-2".to_owned());
        state.clear_clarify_prompts();
        state.note = None;
        state.error = None;
        state.apply_clarify_answer_outcome(
            "rt-1",
            Some("stored-1"),
            connection_generation,
            pending,
            false,
            Err(ProtocolError::Transport("timeout".to_owned())),
        );
        assert!(state.pending_clarify.is_none());
        assert!(
            !state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("c1"))
        );
    }

    #[test]
    fn settled_clarify_is_not_resurrected_and_failed_answer_preserves_queue() {
        let mut state = live_state("rt-1", 3);
        state.selected = Some("stored-1".to_owned());
        state.handle_event(clarify_event("first", "First?"));
        state.handle_event(clarify_event("second", "Second?"));
        let connection_generation = state.connect_gen;

        // Simulate an in-flight first answer that already advanced to the second prompt.
        let first = state.pending_clarify.take().expect("first pending");
        state.pending_clarify = state.pending_clarifies.pop_front();
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("second")
        );

        // The gateway settles first while the RPC is still in flight; a late failure must not
        // bring the settled card back (and must not clobber the current second card).
        state.handle_event(GatewayEvent {
            kind: "clarify.settled".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"prompt_id": "first"}),
            ..GatewayEvent::default()
        });
        assert!(state.settled_clarify_ids.contains("first"));
        state.apply_clarify_answer_outcome(
            "rt-1",
            Some("stored-1"),
            connection_generation,
            first.clone(),
            false,
            Err(ProtocolError::Transport("timeout".to_owned())),
        );
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("second")
        );
        assert!(state.error.is_none(), "settled late failure is ignored");

        // An unsettled failure restores its card to the front and pushes the current prompt
        // back into the queue instead of dropping it.
        state.settled_clarify_ids.clear();
        let mut failed = first;
        failed.prompt_id = "first-again".to_owned();
        state.apply_clarify_answer_outcome(
            "rt-1",
            Some("stored-1"),
            connection_generation,
            failed,
            false,
            Err(ProtocolError::Transport("timeout".to_owned())),
        );
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("first-again")
        );
        assert_eq!(
            state
                .pending_clarifies
                .front()
                .map(|p| p.prompt_id.as_str()),
            Some("second"),
            "queued prompt must survive a failed answer"
        );

        // A spawn failure while a queue exists keeps both the current card and the queue.
        let current = state.pending_clarify.take().expect("current pending");
        state.restore_failed_clarify(current, "Clarify answer could not start.".to_owned());
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("first-again")
        );
        assert_eq!(
            state
                .pending_clarifies
                .front()
                .map(|p| p.prompt_id.as_str()),
            Some("second")
        );
    }

    #[test]
    fn active_session_registry_tracks_snapshot_activate_and_detach() {
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "rt-1",
            "stored_session_id": "stored-1",
            "messages": [{"role": "user", "text": "Hello"}],
            "running": false,
            "execution_generation": 2,
            "revision": 4,
            "last_sequence": 8,
            "replay_epoch": "e1",
            "session_key": "session-key-1"
        }))
        .unwrap();
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.apply_resumed_session(snapshot, "stored-1");
        assert_eq!(state.current_active.as_deref(), Some("stored-1"));
        let entry = state.active_sessions.get("stored-1").expect("active entry");
        assert_eq!(entry.runtime_id, "rt-1");
        assert_eq!(entry.subscription_id, "session-key-1");

        state.apply_active_list(SessionActiveListResult {
            sessions: vec![SessionActiveItem {
                id: "rt-1".to_owned(),
                session_key: "session-key-2".to_owned(),
                current: true,
                ..SessionActiveItem::default()
            }],
        });
        assert_eq!(state.active_session_items.len(), 1);
        assert_eq!(
            state.active_sessions["stored-1"].subscription_id,
            "session-key-2"
        );

        state.detach_all_active("switching");
        assert!(state.active_sessions.is_empty());
        assert!(state.current_active.is_none());
    }

    #[test]
    fn detached_session_events_are_ignored_after_switch() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("old".to_owned());
        state.runtime_session = Some("rt-old".to_owned());
        state.active_sessions.insert(
            "old".to_owned(),
            ActiveSessionEntry {
                runtime_id: "rt-old".to_owned(),
                subscription_id: "sub-old".to_owned(),
            },
        );
        state.current_active = Some("old".to_owned());
        state.detach_all_active("switching");
        state.selected = Some("new".to_owned());
        state.runtime_session = Some("rt-new".to_owned());
        state.timeline = Timeline::new();
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-old".to_owned()),
            execution_generation: Some(2),
            seq: Some(9),
            payload: json!({"text": "leaked from old"}),
            ..GatewayEvent::default()
        });
        assert!(
            state.timeline.is_empty(),
            "detached session event must not render"
        );
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-new".to_owned()),
            execution_generation: Some(2),
            seq: Some(2),
            payload: json!({"text": "new session"}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.timeline.entries()[0].text, "new session");
    }

    #[test]
    fn reattach_snapshot_restores_an_open_clarify_card() {
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "rt-1",
            "stored_session_id": "stored-1",
            "messages": [{"role": "user", "text": "Hello"}],
            "running": true,
            "execution_generation": 4,
            "last_sequence": 12,
            "replay_epoch": "epoch-1",
            "prompts": [{
                "kind": "clarify",
                "prompt_id": "clarify-4",
                "execution_generation": 4,
                "question": "Which target?",
                "choices": ["staging", "prod"]
            }]
        }))
        .expect("snapshot parses");
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.apply_resumed_session(snapshot, "stored-1");
        let pending = state
            .pending_clarify
            .as_ref()
            .expect("open clarify restored from the snapshot");
        assert_eq!(pending.prompt_id, "clarify-4");
        assert_eq!(pending.questions[0].choices, ["staging", "prod"]);
    }

    #[test]
    fn demo_send_is_blocked_while_busy() {
        let mut state = State::demo_scene("streaming");
        state.draft = TextEdit::new("ignored");
        assert!(!state.can_send());
        state.send();
        assert!(state.draft.text == "ignored");
    }

    fn live_state(runtime: &str, generation: i64) -> State {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.runtime_session = Some(runtime.to_owned());
        state.execution_generation = Some(generation);
        state.busy = true;
        state
    }

    impl State {
        fn live_state_for_tests() -> Self {
            let mut state = State::new(Endpoint::default(), None);
            state.phase = Phase::Ready;
            state
        }
    }

    #[test]
    fn history_user_image_refs_load_into_the_media_store() {
        let png = include_bytes!("../../../fixtures/demo-cat.png");
        let data = format!("data:image/png;base64,{}", encode_base64(png));
        let mut state = State::demo_scene("empty");
        state.timeline.load_history(&[serde_json::from_value(json!({
            "role": "user",
            "text": format!("@image:{data}\nrestored image"),
            "row_id": 7
        }))
        .unwrap()]);
        let entry = &state.timeline.entries()[0];
        assert_eq!(entry.text, "restored image");
        assert_eq!(entry.attachment_previews, std::slice::from_ref(&data));
        state.sync_media();
        match state.media.get(&data) {
            Some(crate::media::MediaEntry {
                status: crate::media::MediaStatus::Ready(image),
            }) => {
                let _ = image.wait();
            }
            _ => panic!("restored user attachment should decode into the media store"),
        }
    }

    #[test]
    fn external_message_start_marks_the_turn_for_prompt_reconciliation() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        state.busy = false;
        state.can_stop = false;
        state.handle_event(GatewayEvent {
            kind: "message.start".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(3),
            payload: json!({}),
            ..GatewayEvent::default()
        });
        assert!(state.external_turn);
        assert_eq!(state.external_turn_insert_at, Some(0));
        assert!(state.busy);
        assert!(state.can_stop);

        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(3),
            payload: json!({"text": "Answer"}),
            ..GatewayEvent::default()
        });
        state.handle_event(GatewayEvent {
            kind: "message.complete".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(3),
            payload: json!({"text": "Answer"}),
            ..GatewayEvent::default()
        });
        assert!(!state.external_turn);
        assert!(state.external_turn_insert_at.is_none());
        assert!(!state.busy);

        // Our own optimistic send is not an external turn and does not trigger reconciliation.
        let mut state = live_state("rt-1", 2);
        state.own_prompt_pending = true;
        state.handle_event(GatewayEvent {
            kind: "message.start".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(3),
            payload: json!({}),
            ..GatewayEvent::default()
        });
        assert!(!state.own_prompt_pending);
        assert!(!state.external_turn);
        assert!(state.external_turn_insert_at.is_none());
    }

    #[test]
    fn reasoning_events_reach_the_timeline_and_respect_generation() {
        let mut state = live_state("rt-1", 2);
        state.handle_event(GatewayEvent {
            kind: "reasoning.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            payload: json!({"text": "First thought chunk."}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.timeline.entries().len(), 1);
        assert_eq!(
            state.timeline.entries()[0].role,
            hermes_protocol::EntryRole::Reasoning
        );
        assert!(state.timeline.entries()[0].streaming);

        state.handle_event(GatewayEvent {
            kind: "reasoning.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(1),
            payload: json!({"text": "stale"}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.timeline.entries()[0].text, "First thought chunk.");

        state.handle_event(GatewayEvent {
            kind: "message.complete".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            payload: json!({"text": "Final answer."}),
            ..GatewayEvent::default()
        });
        assert!(!state.timeline.entries()[0].streaming);
        assert!(!state.busy);
    }

    #[test]
    fn batched_schedule_approval_toggles_jobs_and_sends_only_kept_include() {
        let request: ApprovalRequest = serde_json::from_value(json!({
            "kind": "approval",
            "prompt_id": "batch-1",
            "approval_kind": "schedule",
            "command": "<cronjob_manage> (schedule 3 jobs)",
            "description": "Schedule these 3 jobs",
            "choices": ["once", "session", "always", "deny"],
            "allow_session": true,
            "allow_permanent": true,
            "jobs": [
                {"index": 1, "name": "Check-in", "summary": "morning"},
                {"index": 2, "name": "Pack", "summary": "evening"},
                {"index": 3, "name": "Report", "summary": "friday"}
            ]
        }))
        .unwrap();
        assert_eq!(request.card_kind(), "schedule");
        assert_eq!(request.batched_jobs().len(), 3);
        let mut pending = PendingApproval::new(ApprovalReply::Demo, request);
        assert_eq!(pending.include_indices(), [1, 2, 3]);
        pending.toggle_job(2);
        assert!(!pending.includes_job(2));
        assert_eq!(pending.include_indices(), [1, 3]);
        assert_eq!(pending.include_for_choice("once"), Ok(Some(vec![1, 3])));
        assert_eq!(pending.include_for_choice("session"), Ok(Some(vec![1, 3])));
        assert_eq!(pending.include_for_choice("always"), Ok(Some(vec![1, 3])));
        assert_eq!(pending.include_for_choice("deny"), Ok(None));

        pending.toggle_job(1);
        pending.toggle_job(3);
        assert!(pending.include_indices().is_empty());
        assert_eq!(
            pending.include_for_choice("once"),
            Err("Select at least one job to allow.")
        );
        assert_eq!(pending.include_for_choice("deny"), Ok(None));
    }

    #[test]
    fn schedule_approval_blocks_empty_allow_and_reports_demo_include() {
        let request: ApprovalRequest = serde_json::from_value(json!({
            "kind": "approval",
            "prompt_id": "batch-demo",
            "approval_kind": "schedule",
            "command": "<cronjob_manage>",
            "description": "Schedule two jobs",
            "choices": ["once", "deny"],
            "jobs": [
                {"index": 1, "name": "One"},
                {"index": 2, "name": "Two"}
            ]
        }))
        .unwrap();
        let mut state = State::demo_scene("empty");
        state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, request));
        state.toggle_approval_job(1);
        state.toggle_approval_job(2);
        state.respond_approval("once");
        assert!(
            state.pending_approval.is_some(),
            "empty selection keeps the card"
        );
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Select at least one job")
        );

        state.toggle_approval_job(2);
        state.respond_approval("once");
        assert!(state.pending_approval.is_none());
        assert!(state.error.is_none());
        assert!(
            state.note.as_deref().unwrap_or("").contains("jobs 2"),
            "note was {:?}",
            state.note
        );

        let request: ApprovalRequest = serde_json::from_value(json!({
            "kind": "approval",
            "approval_kind": "schedule",
            "command": "<cronjob_manage>",
            "choices": ["once", "deny"],
            "jobs": [{"index": 1, "name": "One"}, {"index": 2, "name": "Two"}]
        }))
        .unwrap();
        state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, request));
        state.respond_approval("deny");
        assert!(state.pending_approval.is_none());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("answered `deny` (nothing was sent)")
        );
    }

    #[test]
    fn approval_command_edit_opens_cancels_and_keeps_gateway_choice_unchanged() {
        let mut state = State::demo_scene("approval");
        assert!(state.approval_command_draft.is_none());
        state.toggle_approval_command_edit();
        assert_eq!(
            state
                .approval_command_draft
                .as_ref()
                .map(|draft| draft.text.as_str()),
            Some("rm -rf target/debug && cargo test -p hermes-protocol")
        );
        state.approval_command_draft = Some(TextEdit::new("cargo test -p hermes-rune"));
        state.toggle_approval_command_edit();
        assert!(state.approval_command_draft.is_none());

        state.toggle_approval_command_edit();
        state.respond_approval("once");
        assert!(state.pending_approval.is_none());
        assert!(state.approval_command_draft.is_none());
        assert!(state.note.as_deref().unwrap_or("").contains("once"));
    }

    #[test]
    fn approval_command_draft_survives_unsent_attempts() {
        let mut state = live_state("rt-1", 2);
        let request: ApprovalRequest = serde_json::from_value(json!({
            "kind": "approval",
            "command": "rm -rf build",
            "choices": ["once", "deny"]
        }))
        .unwrap();
        state.pending_approval = Some(PendingApproval::new(
            ApprovalReply::Canonical {
                prompt_id: "prompt-draft".to_owned(),
                execution_generation: 2,
            },
            request.clone(),
        ));
        state.approval_command_draft = Some(TextEdit::new("echo edited command"));
        // No client/handle in this unit state: the answer cannot be sent.
        state.respond_approval("once");
        assert!(state.pending_approval.is_some(), "card must come back");
        assert_eq!(
            state
                .approval_command_draft
                .as_ref()
                .map(|draft| draft.text.as_str()),
            Some("echo edited command"),
            "command draft must survive a failed send"
        );

        // Server-request cards also preserve the draft when there is no client.
        state.pending_approval = Some(PendingApproval::new(
            ApprovalReply::ServerRequest(json!(7)),
            request,
        ));
        state.respond_approval("once");
        assert!(state.pending_approval.is_some());
        assert_eq!(
            state
                .approval_command_draft
                .as_ref()
                .map(|draft| draft.text.as_str()),
            Some("echo edited command")
        );
    }

    #[test]
    fn canonical_approval_event_opens_a_fenced_card_and_settled_clears_it() {
        let mut state = live_state("rt-1", 2);
        state.handle_event(GatewayEvent {
            kind: "approval.request".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            payload: json!({
                "kind": "approval",
                "prompt_id": "prompt-7",
                "execution_generation": 2,
                "command": "rm -rf build",
                "description": "Remove build output",
                "choices": ["once", "session", "deny"]
            }),
            ..GatewayEvent::default()
        });
        let pending = state
            .pending_approval
            .as_ref()
            .expect("approval card opens");
        assert!(matches!(
            &pending.reply,
            ApprovalReply::Canonical { prompt_id, execution_generation }
                if prompt_id == "prompt-7" && *execution_generation == 2
        ));
        assert_eq!(pending.request.command, "rm -rf build");
        assert_eq!(
            pending.request.offered_choices(),
            ["once", "session", "deny"]
        );

        state.handle_event(GatewayEvent {
            kind: "approval.settled".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"prompt_id": "prompt-7", "kind": "approval"}),
            ..GatewayEvent::default()
        });
        assert!(
            state.pending_approval.is_none(),
            "settled prompt closes the card"
        );
    }

    #[test]
    fn pending_queue_reconciles_fifo_fences_and_monotonic_status() {
        let mut state = State::new(Endpoint::default(), None);
        let rows: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"adm-1","status":"queued","text":"first","controls":["steer","replace"],"input_id":"in-1"},
            {"admission_id":"adm-2","status":"started","text":"running now","steering":true},
            {"admission_id":"adm-3","status":"unknown","text":"lost","execution_generation":4,
             "detached_hold":{"first_detected_at":10.0,"check_deadline_at":20.0,"remaining_s":4.5}}
        ]))
        .unwrap();
        state.apply_pending_admissions(
            &rows,
            Some(QueueFence {
                epoch: "e1".to_owned(),
                sequence: 5,
            }),
            Some(true),
        );
        assert!(state.queue_held);
        assert_eq!(state.queued_admissions.len(), 3, "started rows are tracked");
        let visible = state.visible_queued_admissions();
        assert_eq!(
            visible
                .iter()
                .map(|e| e.admission_id.as_str())
                .collect::<Vec<_>>(),
            ["adm-1", "adm-3"],
            "started row is not shown in the queue panel"
        );
        assert_eq!(visible[0].text, "first");
        assert!(visible[0].can_replace());
        assert_eq!(visible[0].controls, ["steer", "replace"]);
        assert!(visible[1].is_unknown());
        assert_eq!(
            visible[1]
                .detached_hold
                .as_ref()
                .map(|hold| hold.remaining_s),
            Some(4.5)
        );

        // A delayed snapshot from the same epoch is ignored, including its queue_held.
        state.apply_pending_admissions(
            &[],
            Some(QueueFence {
                epoch: "e1".to_owned(),
                sequence: 4,
            }),
            Some(false),
        );
        assert!(state.queue_held);
        assert_eq!(state.visible_queued_admissions().len(), 2);

        // A newer snapshot drops absent rows, adds a new row and never regresses unknown to queued.
        let newer: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"adm-1","status":"started","text":"first","input_id":"in-1"},
            {"admission_id":"adm-3","status":"queued","text":"lost","execution_generation":4},
            {"admission_id":"adm-4","status":"queued","text":"third","controls":["replace"]}
        ]))
        .unwrap();
        state.apply_pending_admissions(
            &newer,
            Some(QueueFence {
                epoch: "e1".to_owned(),
                sequence: 6,
            }),
            Some(false),
        );
        assert!(!state.queue_held);
        assert!(state.queued_admission("adm-2").is_none());
        assert_eq!(state.queued_admission("adm-1").unwrap().status, "started");
        assert_eq!(state.queued_admission("adm-3").unwrap().status, "unknown");
        assert_eq!(
            state
                .visible_queued_admissions()
                .iter()
                .map(|e| e.admission_id.as_str())
                .collect::<Vec<_>>(),
            ["adm-3", "adm-4"]
        );

        // A different epoch is a later owner numbering even with a lower sequence.
        state.apply_pending_admissions(
            &[],
            Some(QueueFence {
                epoch: "e2".to_owned(),
                sequence: 1,
            }),
            None,
        );
        assert!(state.queued_admissions.is_empty());
    }

    #[test]
    fn late_queue_receipt_does_not_resurrect_removed_admission() {
        let mut state = State::new(Endpoint::default(), None);
        let initial: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"adm-old","status":"queued","text":"old","sequence":7}
        ]))
        .unwrap();
        state.apply_pending_admissions(
            &initial,
            Some(QueueFence {
                epoch: "e1".to_owned(),
                sequence: 7,
            }),
            Some(false),
        );
        assert!(state.queued_admission("adm-old").is_some());

        // A newer snapshot removes the admission.
        state.apply_pending_admissions(
            &[],
            Some(QueueFence {
                epoch: "e1".to_owned(),
                sequence: 8,
            }),
            Some(false),
        );
        assert!(state.queued_admission("adm-old").is_none());

        // The late prompt.submit receipt (older sequence, retired id) must not resurrect it.
        let late: AdmissionStatus = serde_json::from_value(json!({
            "admission_id": "adm-old",
            "status": "queued",
            "text": "old",
            "sequence": 7
        }))
        .unwrap();
        state.apply_admission_status(&late, Some("old"));
        assert!(state.queued_admission("adm-old").is_none());

        // A different id with an older/equal sequence is also ignored while the fence is newer.
        let stale_other: AdmissionStatus = serde_json::from_value(json!({
            "admission_id": "adm-ghost",
            "status": "queued",
            "text": "ghost",
            "sequence": 8
        }))
        .unwrap();
        state.apply_admission_status(&stale_other, Some("ghost"));
        assert!(state.queued_admission("adm-ghost").is_none());

        // A genuinely newer receipt is accepted.
        let fresh: AdmissionStatus = serde_json::from_value(json!({
            "admission_id": "adm-fresh",
            "status": "queued",
            "text": "fresh",
            "sequence": 9
        }))
        .unwrap();
        state.apply_admission_status(&fresh, Some("fresh"));
        assert!(state.queued_admission("adm-fresh").is_some());
    }

    #[test]
    fn partial_pending_submissions_merge_without_dropping_rows_and_skip_bad_rows() {
        let mut state = live_state("rt-1", 2);
        let initial: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"q1","status":"queued","text":"first"},
            {"admission_id":"q2","status":"queued","text":"second"}
        ]))
        .unwrap();
        state.apply_pending_admissions(
            &initial,
            Some(QueueFence {
                epoch: "e1".to_owned(),
                sequence: 5,
            }),
            Some(false),
        );

        // pending_submissions is a partial forwarded-owner list: q3 is added, q1/q2 stay, and
        // one malformed row is skipped without losing the whole array.
        state.handle_event(GatewayEvent {
            kind: "session.info".to_owned(),
            session_id: Some("rt-1".to_owned()),
            replay_epoch: Some("e1".to_owned()),
            seq: Some(6),
            payload: json!({
                "pending_submissions": [
                    {"admission_id":"q3","status":"queued","text":"third","sequence":6},
                    "malformed-row"
                ],
                "queue_held": false
            }),
            ..GatewayEvent::default()
        });
        assert!(state.queued_admission("q1").is_some());
        assert!(state.queued_admission("q2").is_some());
        assert_eq!(
            state
                .queued_admission("q3")
                .map(|entry| entry.text.as_str()),
            Some("third")
        );

        // A full `pending` list still reconciles completely (absent rows leave the queue).
        state.handle_event(GatewayEvent {
            kind: "session.info".to_owned(),
            session_id: Some("rt-1".to_owned()),
            replay_epoch: Some("e1".to_owned()),
            seq: Some(7),
            payload: json!({"pending": [{"admission_id":"q3","status":"started","text":"third","sequence":7}]}),
            ..GatewayEvent::default()
        });
        assert!(state.queued_admission("q1").is_none());
        assert!(state.queued_admission("q2").is_none());
        assert_eq!(
            state
                .queued_admission("q3")
                .map(|entry| entry.status.as_str()),
            Some("started")
        );
    }

    #[test]
    fn queue_receipts_merge_monotonically_and_terminal_retires() {
        let mut state = State::new(Endpoint::default(), None);
        let receipt: PromptSubmitResult = serde_json::from_value(json!({
            "admission_id":"adm-r","ref":{"session_id":"s"},"sequence":2,
            "status":"queued","execution_generation":3
        }))
        .unwrap();
        let admission = receipt
            .queued_admission("hello queue")
            .expect("queued admission");
        state.apply_admission_status(&admission, Some("hello queue"));
        assert_eq!(state.visible_queued_admissions().len(), 1);
        assert_eq!(state.queued_admission("adm-r").unwrap().text, "hello queue");

        state.begin_queue_edit("adm-r");
        assert!(state.queue_edit.is_some());
        let submission_id = state.queue_edit.as_ref().unwrap().submission_id.clone();

        // An unknown snapshot elevates the status; a late queued receipt cannot regress it.
        let unknown: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"adm-r","status":"unknown","text":"hello queue","execution_generation":5}
        ]))
        .unwrap();
        state.apply_pending_admissions(&unknown, None, None);
        state.apply_admission_status(&admission, Some("hello queue"));
        let entry = state.queued_admission("adm-r").unwrap();
        assert_eq!(entry.status, "unknown");
        assert_eq!(entry.execution_generation, Some(5));
        assert!(
            state
                .queue_edit
                .as_ref()
                .is_some_and(|e| e.submission_id == submission_id)
        );

        // A terminal receipt retires the row and closes its editor.
        let terminal: AdmissionStatus = serde_json::from_value(json!({
            "admission_id":"adm-r","status":"terminal","outcome":"completed"
        }))
        .unwrap();
        state.apply_admission_status(&terminal, Some("hello queue"));
        assert!(state.queued_admission("adm-r").is_none());
        assert!(state.queue_edit.is_none());
    }

    #[test]
    fn queue_edit_response_applies_after_editor_is_closed() {
        let mut state = State::new(Endpoint::default(), None);
        let old: AdmissionStatus = serde_json::from_value(json!({
            "admission_id": "old-admission",
            "status": "queued",
            "text": "old words",
            "controls": ["replace"],
            "execution_generation": 3
        }))
        .unwrap();
        state.apply_admission_status(&old, Some("old words"));
        state.begin_queue_edit("old-admission");
        let edit = state.queue_edit.clone().expect("queue edit open");
        state.queue_edit.as_mut().unwrap().draft = TextEdit::new("edited words");
        // Simulate the user cancelling (or a snapshot closing) the editor before the RPC reply.
        state.cancel_queue_edit();
        assert!(state.queue_edit.is_none());

        let fresh: AdmissionStatus = serde_json::from_value(json!({
            "admission_id": "new-admission",
            "status": "queued",
            "text": "edited words",
            "controls": ["replace"],
            "execution_generation": 3
        }))
        .unwrap();
        state.apply_queue_edit_outcome(
            &edit.admission_id,
            &edit.submission_id,
            "edited words",
            Ok(fresh),
        );

        assert!(state.queued_admission("old-admission").is_none());
        let new = state
            .queued_admission("new-admission")
            .expect("replacement admission recorded");
        assert_eq!(new.text, "edited words");
        assert_eq!(new.status, "queued");
        assert!(state.queue_edit.is_none());
    }

    #[test]
    fn resumed_session_and_info_event_restore_and_clear_queue() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id":"rt-1",
            "stored_session_id":"stored-1",
            "messages":[],
            "running":true,
            "execution_generation":2,
            "revision":1,
            "replay_epoch":"e1",
            "last_sequence":7,
            "queue_held":true,
            "pending":[
                {"admission_id":"q1","status":"queued","text":"first follow-up",
                 "controls":["steer","replace"],"execution_generation":2},
                {"admission_id":"u1","status":"unknown","text":"lost turn",
                 "execution_generation":1,
                 "detached_hold":{"first_detected_at":10.0,"check_deadline_at":20.0,"remaining_s":5.0}}
            ]
        }))
        .unwrap();
        state.apply_resumed_session(snapshot, "stored-1");
        assert!(state.queue_held);
        assert_eq!(
            state
                .visible_queued_admissions()
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            ["first follow-up", "lost turn"]
        );
        assert_eq!(
            state.queued_admission("q1").unwrap().controls,
            ["steer", "replace"]
        );

        // A newer canonical session.info replaces the pending list and releases the hold.
        state.handle_event(GatewayEvent {
            kind: "session.info".to_owned(),
            session_id: Some("rt-1".to_owned()),
            replay_epoch: Some("e1".to_owned()),
            seq: Some(8),
            payload: json!({"pending": [], "queue_held": false}),
            ..GatewayEvent::default()
        });
        assert!(!state.queue_held);
        assert!(state.queued_admissions.is_empty());
    }

    #[test]
    fn queue_edit_cancel_delete_recover_and_hold_actions_in_demo() {
        let mut state = State::demo_scene("empty");
        let rows: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"q1","status":"queued","text":"first queued","input_id":"in-1",
             "controls":["replace","steer"]},
            {"admission_id":"q2","status":"queued","text":"second queued","controls":["replace"]},
            {"admission_id":"u1","status":"unknown","text":"lost words","execution_generation":4,
             "detached_hold":{"first_detected_at":1.0,"check_deadline_at":2.0,"remaining_s":3.0}}
        ]))
        .unwrap();
        state.apply_pending_admissions(
            &rows,
            Some(QueueFence {
                epoch: "e".to_owned(),
                sequence: 1,
            }),
            Some(true),
        );
        assert!(state.queue_held);
        assert_eq!(state.visible_queued_admissions().len(), 3);

        // Lost words can be recovered into the composer without discarding the card.
        state.recover_queued_admission_text("u1");
        assert_eq!(state.draft.text, "lost words");
        assert!(state.queued_admission("u1").is_some());

        // Editing a queued row uses a stable submission id; demo save updates the text.
        state.begin_queue_edit("q1");
        let edit = state.queue_edit.as_ref().expect("edit open");
        assert_eq!(edit.admission_id, "q1");
        assert_eq!(edit.original_text, "first queued");
        assert_eq!(edit.draft.text, "first queued");
        assert!(!edit.submission_id.is_empty());
        // Saving an unchanged text closes the editor without sending an RPC.
        state.save_queue_edit();
        assert!(state.queue_edit.is_none());
        assert_eq!(state.queued_admission("q1").unwrap().text, "first queued");
        assert!(state.note.as_deref().unwrap_or("").contains("unchanged"));
        state.begin_queue_edit("q1");
        state.queue_edit.as_mut().unwrap().draft = TextEdit::new("edited queued");
        state.save_queue_edit();
        assert!(state.queue_edit.is_none());
        assert_eq!(state.queued_admission("q1").unwrap().text, "edited queued");
        assert!(state.note.as_deref().unwrap_or("").contains("updated"));

        // Empty edits stay in the editor with an error; cancel closes it.
        state.begin_queue_edit("q2");
        state.queue_edit.as_mut().unwrap().draft = TextEdit::new("   ");
        state.save_queue_edit();
        assert!(state.queue_edit.is_some());
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("cannot be empty")
        );
        state.cancel_queue_edit();
        assert!(state.queue_edit.is_none());

        // Unknown rows cannot be replaced; they can be checked, refreshed and discarded.
        state.begin_queue_edit("u1");
        assert!(state.queue_edit.is_none());
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("no longer be edited")
        );
        state.recheck_detached_hold("u1");
        assert!(state.note.as_deref().unwrap_or("").contains("alive"));
        state.refresh_queue_admission("q2");
        assert!(state.note.as_deref().unwrap_or("").contains("still queued"));
        state.resume_queued_prompts();
        assert!(!state.queue_held);
        assert!(state.note.as_deref().unwrap_or("").contains("resumed"));

        state.delete_queued_admission("q2");
        assert!(state.queued_admission("q2").is_none());
        state.begin_queue_edit("q1");
        state.delete_queued_admission("q1");
        assert!(state.queued_admission("q1").is_none());
        assert!(state.queue_edit.is_none());
        state.delete_queued_admission("u1");
        assert!(state.queued_admission("u1").is_none());
        assert!(state.note.as_deref().unwrap_or("").contains("acknowledged"));

        // An unknown row without a generation cannot be acknowledged (needs a reopen).
        let missing: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"u2","status":"unknown","text":"no generation"}
        ]))
        .unwrap();
        state.apply_pending_admissions(&missing, None, None);
        state.delete_queued_admission("u2");
        assert!(state.queued_admission("u2").is_some());
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("no execution generation")
        );
    }

    #[test]
    fn session_usage_events_update_the_active_session_snapshot() {
        let mut state = live_state("rt-1", 2);
        state.handle_event(GatewayEvent {
            kind: "session.usage".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({
                "model": "claude",
                "input": 10,
                "output": 20,
                "total": 30,
                "context_used": 1200,
                "context_max": 200000,
                "context_percent": 1,
                "cost_usd": 0.25
            }),
            ..GatewayEvent::default()
        });
        let usage = state.session_usage.as_ref().expect("usage snapshot stored");
        assert_eq!(usage.total, 30);
        assert_eq!(usage.context_used, Some(1200));
        assert_eq!(usage.cost_usd, Some(0.25));

        // Older tickers nest the counters under `usage`; newer canonical frames put them at top level.
        state.handle_event(GatewayEvent {
            kind: "session.usage".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"usage": {"input": 5, "total": 7, "model": "claude"}}),
            ..GatewayEvent::default()
        });
        let usage = state.session_usage.as_ref().unwrap();
        assert_eq!(usage.input, 5);
        assert_eq!(usage.total, 7);

        // Usage from another session must not overwrite the active snapshot.
        state.handle_event(GatewayEvent {
            kind: "session.usage".to_owned(),
            session_id: Some("other".to_owned()),
            payload: json!({"total": 999}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.session_usage.as_ref().unwrap().total, 7);

        // A partial frame without a `usage` object must not zero the counters or model; it
        // updates only the metadata marker it carries.
        let before = state.session_usage.as_ref().unwrap().clone();
        state.handle_event(GatewayEvent {
            kind: "session.usage".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"prompt_cache_warm_until": 0.0}),
            ..GatewayEvent::default()
        });
        let after = state.session_usage.as_ref().unwrap();
        assert_eq!(after.model, before.model);
        assert_eq!(after.input, before.input);
        assert_eq!(after.output, before.output);
        assert_eq!(after.total, before.total);
        assert_eq!(after.prompt_cache_warm_until, Some(0.0));
        assert_eq!(
            after.extra.get("prompt_cache_warm_until"),
            Some(&json!(0.0))
        );
    }

    #[test]
    fn demo_session_insight_actions_and_new_chat_reset() {
        let mut state = State::demo_scene("empty");
        state.refresh_session_insights();
        state.resume_queued_prompts();
        state.move_session_workspace(" /repo/app ");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("workspace moved to /repo/app")
        );

        state.refresh_rollbacks();
        assert!(state.note.as_deref().unwrap_or("").contains("checkpoints"));
        state.restore_rollback("abc123", None, None);
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("restored checkpoint abc123")
        );
        state.preview_rollback_diff("abc123");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("diff for checkpoint")
        );
        state.refresh_rollback_session_diff();
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("workspace diff")
        );

        state.load_subagent_tail("sa-1");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("no live subagent")
        );
        state.steer_subagent("sa-1", "focus on tests");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("steer queued for sa-1")
        );
        state.steer_subagent("sa-1", "   ");
        assert!(
            state
                .subagent_error
                .as_deref()
                .unwrap_or("")
                .contains("Type a steer")
        );
        state.subagent_error = None;
        state.interrupt_subagent("sa-1");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("interrupted subagent sa-1")
        );

        state.run_session_control_action("goal.pause", Some(json!({})));
        assert!(state.note.as_deref().unwrap_or("").contains("goal.pause"));

        // Switching chats clears per-session insight state.
        state.session_usage = Some(serde_json::from_value(json!({"total": 1})).unwrap());
        state.session_stats = Some(serde_json::from_value(json!({"total_tokens": 1})).unwrap());
        state.session_context = Some(serde_json::from_value(json!({"context_used": 1})).unwrap());
        state.subagents = Some(serde_json::from_value(json!({"subagents": []})).unwrap());
        state.session_control = Some(serde_json::from_value(json!({"revision": "r"})).unwrap());
        state.rollbacks = Some(serde_json::from_value(json!({"enabled": true})).unwrap());
        state.new_chat();
        assert!(state.session_usage.is_none());
        assert!(state.session_stats.is_none());
        assert!(state.session_context.is_none());
        assert!(state.subagents.is_none());
        assert!(state.session_control.is_none());
        assert!(state.rollbacks.is_none());
    }

    #[test]
    fn session_insight_requests_without_a_connection_report_errors() {
        let mut state = State::new(Endpoint::default(), None);
        state.refresh_session_insights();
        assert!(
            state
                .session_insights_error
                .as_deref()
                .unwrap_or("")
                .contains("Open a connected conversation")
        );
        state.refresh_subagents();
        assert!(
            state
                .subagent_error
                .as_deref()
                .unwrap_or("")
                .contains("Open a connected")
        );
        state.subagent_error = None;
        state.load_subagent_tail("sa-1");
        assert!(state.subagent_error.is_some());
        state.subagent_error = None;
        state.steer_subagent("sa-1", "go");
        assert!(state.subagent_error.is_some());
        state.subagent_error = None;
        state.interrupt_subagent("sa-1");
        assert!(state.subagent_error.is_some());
        state.refresh_rollbacks();
        assert!(
            state
                .rollback_error
                .as_deref()
                .unwrap_or("")
                .contains("Open a connected")
        );
        state.rollback_error = None;
        state.restore_rollback("abc", None, None);
        assert!(state.rollback_error.is_some());
        state.rollback_error = None;
        state.preview_rollback_diff("abc");
        assert!(state.rollback_error.is_some());
        state.rollback_error = None;
        state.refresh_rollback_session_diff();
        assert!(state.rollback_error.is_some());
        state.refresh_session_control();
        assert!(
            state
                .session_control_error
                .as_deref()
                .unwrap_or("")
                .contains("Open a connected")
        );
        state.session_control_error = None;
        state.run_session_control_action("goal.pause", None);
        assert!(state.session_control_error.is_some());

        state.error = None;
        state.move_session_workspace("   ");
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Enter a workspace")
        );
        state.error = None;
        state.move_session_workspace("/repo");
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Select a stored")
        );
        state.error = None;
        state.selected = Some("stored-1".to_owned());
        state.move_session_workspace("/repo");
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Not connected")
        );
    }

    #[test]
    fn canonical_schedule_approval_restores_jobs_why_flags_and_edit_details() {
        let mut state = live_state("rt-1", 2);
        state.handle_event(GatewayEvent {
            kind: "approval.request".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            payload: json!({
                "kind": "approval",
                "prompt_id": "batch-7",
                "execution_generation": 2,
                "approval_kind": "schedule",
                "command": "<cronjob_manage> (schedule two jobs)",
                "description": "Schedule \"Check-in\" and \"Pack\"",
                "choices": ["once", "session", "always", "deny"],
                "allow_session": false,
                "allow_permanent": false,
                "smart_denied": true,
                "why": "Saved rule `cron_create` does not cover this job.",
                "edit": {"path": "/tmp/jobs.json", "summary": "Add two jobs"},
                "jobs": [
                    {"index": 1, "name": "Check-in", "summary": "every 2h"},
                    {"index": 2, "name": "Pack", "summary": "every day"}
                ]
            }),
            ..GatewayEvent::default()
        });
        let pending = state
            .pending_approval
            .as_ref()
            .expect("schedule card opens");
        assert_eq!(pending.request.card_kind(), "schedule");
        assert!(pending.request.is_batched_schedule());
        assert_eq!(
            pending.request.offered_choices(),
            ["once", "deny"],
            "smart-denied schedule card offers one-shot allow/deny only"
        );
        assert!(pending.request.why.contains("cron_create"));
        assert_eq!(
            pending.request.edit_summary().as_deref(),
            Some("path: /tmp/jobs.json\nsummary: Add two jobs")
        );
        assert_eq!(pending.selected_jobs, [1, 2]);
        state.toggle_approval_job(1);
        assert_eq!(
            state.pending_approval.as_ref().unwrap().include_indices(),
            [2]
        );
    }

    #[test]
    fn a_second_canonical_approval_does_not_replace_the_open_card() {
        let mut state = live_state("rt-1", 3);
        let approval = |prompt_id: &str| GatewayEvent {
            kind: "approval.request".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({
                "kind": "approval",
                "prompt_id": prompt_id,
                "execution_generation": 3,
                "command": "echo one",
                "choices": ["once", "deny"]
            }),
            ..GatewayEvent::default()
        };
        state.handle_event(approval("first"));
        state.handle_event(approval("second"));
        let pending = state.pending_approval.as_ref().expect("first card remains");
        assert!(matches!(
            &pending.reply,
            ApprovalReply::Canonical { prompt_id, .. } if prompt_id == "first"
        ));
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("second approval")
        );
    }

    #[test]
    fn reattach_snapshot_restores_transcript_running_turn_and_open_approval() {
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "rt-1",
            "stored_session_id": "stored-1",
            "message_count": 2,
            "messages": [
                {"role": "user", "text": "Hello"},
                {"role": "assistant", "text": "Hi there"}
            ],
            "running": true,
            "execution_generation": 4,
            "last_sequence": 17,
            "replay_epoch": "epoch-1",
            "revision": 12,
            "info": {"provider": "anthropic", "model": "claude-sonnet-4.5"},
            "prompts": [{
                "kind": "approval",
                "prompt_id": "prompt-9",
                "execution_generation": 4,
                "choices": ["once", "deny"],
                "command": "rm -rf build",
                "description": "Clean build output"
            }]
        }))
        .expect("snapshot parses");
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.apply_resumed_session(snapshot, "stored-1");

        assert_eq!(state.runtime_session.as_deref(), Some("rt-1"));
        assert_eq!(state.selected.as_deref(), Some("stored-1"));
        assert_eq!(state.execution_generation, Some(4));
        assert_eq!(state.session_revision, Some(12));
        let active = state.active_model.as_ref().expect("model restored");
        assert_eq!(active.provider, "anthropic");
        assert_eq!(active.model, "claude-sonnet-4.5");
        assert!(
            state.busy,
            "a turn still running at reconnect keeps the composer locked"
        );
        assert!(state.can_stop);
        let texts: Vec<&str> = state
            .timeline
            .entries()
            .iter()
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(texts, ["Hello", "Hi there"]);
        let pending = state
            .pending_approval
            .as_ref()
            .expect("open approval restored");
        assert!(matches!(
            &pending.reply,
            ApprovalReply::Canonical { prompt_id, execution_generation }
                if prompt_id == "prompt-9" && *execution_generation == 4
        ));
        assert_eq!(pending.request.command, "rm -rf build");

        // A later idle snapshot clears the running state and leaves no approval card.
        let idle: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "rt-1",
            "stored_session_id": "stored-1",
            "message_count": 3,
            "messages": [
                {"role": "user", "text": "Hello"},
                {"role": "assistant", "text": "Hi there"},
                {"role": "assistant", "text": "Finished"}
            ],
            "running": false,
            "execution_generation": 5,
            "prompts": []
        }))
        .unwrap();
        state.apply_resumed_session(idle, "stored-1");
        assert!(!state.busy);
        assert!(!state.can_stop);
        assert!(state.pending_approval.is_none());
        assert_eq!(state.timeline.entries().len(), 3);
        assert_eq!(state.execution_generation, Some(5));
    }

    #[test]
    fn opening_an_already_running_session_streams_live_output_immediately() {
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "runtime-live",
            "stored_session_id": "stored-running",
            "messages": [
                {"role": "user", "text": "Start the long task"}
            ],
            "running": true,
            "execution_generation": 7,
            "revision": 3,
            "last_sequence": 40,
            "replay_epoch": "epoch-live"
        }))
        .expect("resume snapshot parses");
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-running".to_owned());
        // The open path buffers notices until the snapshot binds the runtime session.
        state.buffering_events = true;
        state.apply_resumed_session(snapshot, "stored-running");
        assert_eq!(state.runtime_session.as_deref(), Some("runtime-live"));
        assert!(state.busy);
        assert!(state.can_stop);
        assert!(!state.buffering_events);
        assert_eq!(state.timeline.entries().len(), 1);

        state.handle_event(GatewayEvent {
            kind: "message.start".to_owned(),
            session_id: Some("runtime-live".to_owned()),
            execution_generation: Some(7),
            seq: Some(41),
            replay_epoch: Some("epoch-live".to_owned()),
            ..GatewayEvent::default()
        });
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("runtime-live".to_owned()),
            execution_generation: Some(7),
            seq: Some(42),
            replay_epoch: Some("epoch-live".to_owned()),
            payload: json!({"text": "Streaming while the app opens."}),
            ..GatewayEvent::default()
        });
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.streaming
                    && entry.text.contains("Streaming while the app opens.")),
            "live output from an already-running turn must append without switching sessions"
        );
        state.handle_event(GatewayEvent {
            kind: "message.complete".to_owned(),
            session_id: Some("runtime-live".to_owned()),
            execution_generation: Some(7),
            seq: Some(43),
            replay_epoch: Some("epoch-live".to_owned()),
            payload: json!({"text": "Streaming while the app opens."}),
            ..GatewayEvent::default()
        });
        assert!(!state.busy);
        assert!(!state.can_stop);
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| !entry.streaming && entry.text == "Streaming while the app opens."),
            "message.complete should finalize the streamed reply"
        );
    }

    #[test]
    fn load_more_is_offered_only_when_more_remote_rows_exist() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.sessions = (0..40)
            .map(|index| SessionRow {
                id: format!("s-{index}"),
                ..SessionRow::default()
            })
            .collect();
        state.sessions_total = 55;
        assert!(state.can_load_more());
        state.loading_more_sessions = true;
        assert!(!state.can_load_more());
        state.loading_more_sessions = false;
        state.phase = Phase::Connecting;
        assert!(!state.can_load_more());
        // Demo fixtures never advertise a remote page.
        assert!(!State::demo_scene("demo").can_load_more());
    }

    #[test]
    fn reconnect_backoff_is_capped_and_jittered() {
        assert_eq!(reconnect_base_delay_ms(1), 500);
        assert_eq!(reconnect_base_delay_ms(2), 1_000);
        assert_eq!(reconnect_base_delay_ms(99), 10_000);
        let first = reconnect_backoff(1, 11);
        assert!(first >= Duration::from_millis(500) && first < Duration::from_millis(750));
        let late_a = reconnect_backoff(7, 11);
        let late_b = reconnect_backoff(8, 11);
        assert!(late_b >= Duration::from_millis(10_000));
        assert!(late_b <= Duration::from_millis(10_250));
        assert_ne!(late_a, late_b, "jitter differs by attempt");
        let client_a = reconnect_backoff(1, 111);
        let client_b = reconnect_backoff(1, 222);
        assert_ne!(
            client_a, client_b,
            "different client seeds must not redial in lockstep"
        );
        assert_ne!(fresh_reconnect_seed(), fresh_reconnect_seed());
    }

    #[test]
    fn reconnect_and_reauth_clear_stale_pending_queue() {
        let rows: Vec<AdmissionStatus> = serde_json::from_value(json!([
            {"admission_id":"q1","status":"queued","text":"stale","controls":["replace"]},
            {"admission_id":"q2","status":"unknown","text":"lost","execution_generation":2}
        ]))
        .unwrap();

        // Disconnect / failed reconnect clears queue rows and the paused flag.
        let mut state = live_state("rt-1", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.apply_pending_admissions(&rows, None, Some(true));
        state.begin_queue_edit("q1");
        assert!(!state.queued_admissions.is_empty());
        assert!(state.queue_held);
        assert!(state.queue_edit.is_some());
        state.handle = None;
        state.handle_notice(Notice::Closed {
            reason: "socket dropped".to_owned(),
            code: None,
        });
        assert!(state.queued_admissions.is_empty());
        assert!(!state.queue_held);
        assert!(state.queue_fence.is_none());
        assert!(state.queue_edit.is_none());

        // Reauth also drops stale queue state from the expired connection.
        let mut reauth = State::new(Endpoint::default(), None);
        reauth.phase = Phase::Ready;
        reauth.selected = Some("stored-1".to_owned());
        reauth.apply_pending_admissions(&rows, None, Some(true));
        assert!(!reauth.queued_admissions.is_empty());
        let info = RemoteAuthInfo {
            base_url: "https://gw.example".to_owned(),
            display_host: "gw.example".to_owned(),
            auth_required: true,
            auth_flows: Vec::new(),
            providers: Vec::new(),
        };
        reauth.enter_reauth_required(
            "https://gw.example".to_owned(),
            info,
            "sign-in expired".to_owned(),
        );
        assert!(reauth.queued_admissions.is_empty());
        assert!(!reauth.queue_held);
        assert!(reauth.queue_edit.is_none());
    }

    #[test]
    fn connection_loss_keeps_the_selected_session_for_reattach() {
        let mut state = live_state("rt-1", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.handle = None; // no scheduler in a unit test -> terminal disconnect path
        state.handle_notice(Notice::Closed {
            reason: "gateway closed the socket".to_owned(),
            code: None,
        });
        assert_eq!(state.phase, Phase::Disconnected);
        assert!(
            state.pending_resume,
            "selected session must be reattached on retry"
        );
        assert!(!state.busy);
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Connection lost")
        );
    }

    #[test]
    fn new_chat_cannot_cancel_an_auto_reconnect_wait() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Connecting;
        state.selected = Some("stored-1".to_owned());
        state.pending_resume = true;
        state.reconnect_attempt = 2;
        assert!(state.is_waiting_to_reconnect());
        state.new_chat();
        assert_eq!(state.selected.as_deref(), Some("stored-1"));
        assert!(state.pending_resume);
        assert_eq!(state.reconnect_attempt, 2);
        assert!(state.timeline.is_empty());
    }

    #[test]
    fn stale_generation_events_do_not_append_and_events_advance_the_generation() {
        let mut state = live_state("rt-1", 5);
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(4),
            payload: json!({"text": "stale"}),
            ..GatewayEvent::default()
        });
        assert!(state.timeline.is_empty());

        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(6),
            payload: json!({"text": "fresh"}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.execution_generation, Some(6));
        assert_eq!(state.timeline.entries().len(), 1);
        assert_eq!(state.timeline.entries()[0].text, "fresh");

        state.handle_event(GatewayEvent {
            kind: "message.complete".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(6),
            payload: json!({"text": "fresh"}),
            ..GatewayEvent::default()
        });
        assert!(!state.busy, "completion ends the turn");
        assert!(!state.can_stop);
    }

    #[test]
    fn events_for_another_session_are_ignored() {
        let mut state = live_state("rt-1", 1);
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-other".to_owned()),
            execution_generation: Some(99),
            payload: json!({"text": "not ours"}),
            ..GatewayEvent::default()
        });
        assert!(state.timeline.is_empty());
        assert_eq!(state.execution_generation, Some(1));
    }

    #[test]
    fn reconnect_replay_applies_missed_events_and_dedupes_buffered_overlap() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        state.replay_epoch = Some("epoch-1".to_owned());
        state.last_event_seq = Some(10);
        state.buffering_events = true;
        let delta = |seq: u64, text: &str| GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(seq),
            replay_epoch: Some("epoch-1".to_owned()),
            payload: json!({"text": text}),
            ..GatewayEvent::default()
        };
        // Live frames arriving while the replay request is in flight are held, not applied to
        // a transcript the snapshot/replay owns.
        state.handle_event(delta(12, "B"));
        state.handle_event(delta(13, "C"));
        assert!(state.timeline.is_empty());

        let replay: SessionEventsSinceResult = serde_json::from_value(json!({
            "events": [
                {
                    "type": "message.delta",
                    "session_id": "rt-1",
                    "execution_generation": 2,
                    "seq": 11,
                    "replay_epoch": "epoch-1",
                    "payload": {"text": "A"}
                },
                {
                    "type": "message.delta",
                    "session_id": "rt-1",
                    "execution_generation": 2,
                    "seq": 12,
                    "replay_epoch": "epoch-1",
                    "payload": {"text": "B"}
                }
            ],
            "latest_seq": 12,
            "truncated": false,
            "epoch": "epoch-1"
        }))
        .expect("replay parses");
        state.finish_event_replay(Ok(replay));
        assert!(!state.buffering_events);
        let text: String = state
            .timeline
            .entries()
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        assert_eq!(
            text, "ABC",
            "replay fills the gap and buffered overlap dedupes"
        );
        assert_eq!(state.last_event_seq, Some(13));
        assert!(state.note.as_deref().unwrap_or("").contains("Replayed 2"));
    }

    #[test]
    fn events_for_another_session_do_not_advance_the_active_replay_cursor() {
        let mut state = live_state("rt-1", 2);
        state.replay_epoch = Some("epoch-1".to_owned());
        state.last_event_seq = Some(5);
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-2".to_owned()),
            execution_generation: Some(2),
            seq: Some(99),
            replay_epoch: Some("other-epoch".to_owned()),
            payload: json!({"text": "other"}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.last_event_seq, Some(5));
        assert_eq!(state.replay_epoch.as_deref(), Some("epoch-1"));
        assert!(state.timeline.is_empty());

        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(6),
            replay_epoch: Some("epoch-1".to_owned()),
            payload: json!({"text": "active"}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.last_event_seq, Some(6));
        assert_eq!(state.timeline.entries()[0].text, "active");

        // A duplicate of the active frame is still dropped.
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(6),
            replay_epoch: Some("epoch-1".to_owned()),
            payload: json!({"text": "dup"}),
            ..GatewayEvent::default()
        });
        assert_eq!(state.timeline.entries().len(), 1);
        assert_eq!(state.timeline.entries()[0].text, "active");
    }

    #[test]
    fn replay_gap_requests_a_snapshot_or_records_the_manual_fallback() {
        let mut state = live_state("rt-1", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.handle_event(GatewayEvent {
            kind: "session.replay_gap".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"latest_seq": 12}),
            ..GatewayEvent::default()
        });
        assert!(!state.replay_gap_pending);
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("reopen the session"),
            "without a live handle the gap falls back to reopening: {:?}",
            state.note
        );
    }

    #[test]
    fn repeated_replay_gap_does_not_refresh_in_a_loop() {
        let mut state = live_state("rt-1", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        // Simulate having already spent the one automatic refresh for this selection.
        state.replay_gap_refreshes = 1;
        state.replay_gap_pending = true;
        state.handle_event(GatewayEvent {
            kind: "session.replay_gap".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"latest_seq": 12}),
            ..GatewayEvent::default()
        });
        assert!(!state.replay_gap_pending);
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("reopen the session"),
            "second gap must ask the user to reopen instead of looping: {:?}",
            state.note
        );
        assert_eq!(
            state.replay_gap_refreshes, 1,
            "no further automatic refresh was started"
        );

        // Selecting a session resets the one-refresh budget.
        state.replay_gap_refreshes = 1;
        state.selected = Some("stored-2".to_owned());
        state.select_session("demo-rust");
        assert_eq!(state.replay_gap_refreshes, 0);
    }

    #[test]
    fn replay_gap_inside_a_replay_waits_for_parked_frames_then_refreshes() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        state.replay_epoch = Some("epoch-1".to_owned());
        state.last_event_seq = Some(10);
        state.buffering_events = true;
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(12),
            replay_epoch: Some("epoch-1".to_owned()),
            payload: json!({"text": "live"}),
            ..GatewayEvent::default()
        });
        let replay: SessionEventsSinceResult = serde_json::from_value(json!({
            "events": [
                {
                    "type": "session.replay_gap",
                    "session_id": "rt-1",
                    "payload": {"latest_seq": 20}
                },
                {
                    "type": "message.delta",
                    "session_id": "rt-1",
                    "execution_generation": 2,
                    "seq": 11,
                    "replay_epoch": "epoch-1",
                    "payload": {"text": "missed"}
                }
            ],
            "latest_seq": 20,
            "truncated": false,
            "epoch": "epoch-1"
        }))
        .expect("replay parses");
        state.finish_event_replay(Ok(replay));
        assert!(!state.replay_gap_pending);
        assert!(!state.applying_replay);
        assert_eq!(state.timeline.entries().len(), 1);
        assert_eq!(state.timeline.entries()[0].text, "missedlive");
        assert_eq!(state.last_event_seq, Some(12));
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("reopen the session")
        );
    }

    #[test]
    fn truncated_reconnect_replay_warns_and_still_applies_live_frames() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        state.replay_epoch = Some("epoch-1".to_owned());
        state.last_event_seq = Some(10);
        state.buffering_events = true;
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(12),
            replay_epoch: Some("epoch-1".to_owned()),
            payload: json!({"text": "live"}),
            ..GatewayEvent::default()
        });
        let replay: SessionEventsSinceResult = serde_json::from_value(json!({
            "events": [{
                "type": "message.delta",
                "session_id": "rt-1",
                "execution_generation": 2,
                "seq": 11,
                "replay_epoch": "epoch-1",
                "payload": {"text": "missed"}
            }],
            "latest_seq": 20,
            "truncated": true,
            "epoch": "epoch-1"
        }))
        .unwrap();
        state.finish_event_replay(Ok(replay));
        assert_eq!(state.timeline.entries()[0].text, "live");
        assert_eq!(state.last_event_seq, Some(12));
        assert!(state.note.as_deref().unwrap_or("").contains("truncated"));
    }

    #[test]
    fn replay_epoch_change_resets_the_watermark_and_flushes_buffered_frames() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        state.replay_epoch = Some("old-epoch".to_owned());
        state.last_event_seq = Some(50);
        state.buffering_events = true;
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(3),
            replay_epoch: Some("new-epoch".to_owned()),
            payload: json!({"text": "fresh"}),
            ..GatewayEvent::default()
        });
        let replay: SessionEventsSinceResult = serde_json::from_value(json!({
            "events": [],
            "latest_seq": 2,
            "truncated": false,
            "epoch": "new-epoch"
        }))
        .unwrap();
        state.finish_event_replay(Ok(replay));
        assert_eq!(state.replay_epoch.as_deref(), Some("new-epoch"));
        assert_eq!(state.timeline.entries()[0].text, "fresh");
        assert_eq!(state.last_event_seq, Some(3));
    }

    #[test]
    fn failed_replay_reports_the_error_and_flushes_held_events() {
        let mut state = live_state("rt-1", 2);
        state.selected = Some("stored-1".to_owned());
        state.last_event_seq = Some(1);
        state.buffering_events = true;
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-1".to_owned()),
            execution_generation: Some(2),
            seq: Some(2),
            payload: json!({"text": "kept"}),
            ..GatewayEvent::default()
        });
        state.finish_event_replay(Err(ProtocolError::InvalidFrame("boom".to_owned())));
        assert_eq!(state.timeline.entries()[0].text, "kept");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("replay unavailable")
        );
    }

    #[test]
    fn agent_appearance_edits_update_the_profile_in_demo() {
        let mut state = State::demo_scene("profiles");
        state.open_agents_panel();
        assert!(state.agents_open);
        assert_eq!(state.agent_settings_profile.as_deref(), Some("default"));
        state.select_agent_for_settings("research");
        assert_eq!(state.agent_title_draft.text, "Research");

        state.set_agent_color("#b0124f");
        let row = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert_eq!(
            row.bot_meta().get("color").and_then(Value::as_str),
            Some("#b0124f")
        );
        assert_eq!(crate::agent_avatar::resolve_avatar(row).mask.id, "pink");

        state.set_agent_orb(77, true);
        let row = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert_eq!(
            row.bot_meta().get("shape").and_then(Value::as_str),
            Some("orb:77:inv")
        );
        assert_eq!(
            row.bot_meta().get("imageKind").and_then(Value::as_str),
            Some("shape")
        );
        assert_eq!(crate::agent_avatar::resolve_avatar(row).index, 77);
        assert!(crate::agent_avatar::resolve_avatar(row).inverted);

        state.toggle_agent_invert();
        let row = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert_eq!(
            row.bot_meta().get("shape").and_then(Value::as_str),
            Some("orb:77")
        );

        state.agent_title_draft = TextEdit::new("Scout");
        state.save_agent_title();
        let row = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert_eq!(profile_label_for(row), "Scout");
        assert_eq!(state.agent_title_draft.text, "Scout");

        state.close_agents_panel();
        assert!(!state.agents_open);
        state.open_agents_panel();
        assert_eq!(state.agent_settings_profile.as_deref(), Some("default"));
    }

    #[test]
    fn agent_photo_upload_crops_caches_and_removes_in_demo() {
        let mut state = State::demo_scene("agents");
        let mut rgba = vec![0u8; 4 * 2 * 4];
        for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let color = if i % 2 == 0 { 255 } else { 40 };
            pixel.copy_from_slice(&[color, 80, 255 - color, 255]);
        }
        let png = rune::encode_png_rgba8(4, 2, &rgba).expect("encode fixture");
        let path = std::env::temp_dir().join(format!(
            "hermes-rune-avatar-test-{}-{}.png",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(&path, &png).expect("write fixture");

        state.upload_agent_photo_path(path.clone());
        let row = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert!(row.has_avatar);
        assert_eq!(
            row.bot_meta().get("imageKind").and_then(Value::as_str),
            Some("photo")
        );
        assert!(matches!(
            state
                .avatar_photos
                .get("research")
                .map(|entry| &entry.status),
            Some(crate::media::MediaStatus::Ready(_))
        ));
        assert!(crate::agent_avatar::resolve_avatar(row).wants_photo);

        state.remove_agent_photo();
        let row = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert!(!row.has_avatar);
        assert_eq!(
            row.bot_meta().get("imageKind").and_then(Value::as_str),
            Some("shape")
        );
        assert!(!state.avatar_photos.contains("research"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn agent_settings_load_per_profile_soul_and_model_tab_catalog_in_demo() {
        let mut state = State::demo_scene("agents");
        assert!(state.agents_open);
        assert_eq!(state.agent_settings_profile.as_deref(), Some("research"));
        assert_eq!(state.agent_section, AgentSection::General);
        assert!(state.agent_describe_for.as_deref() == Some("research"));
        assert!(state.agent_soul_baseline.contains("# Research"));
        assert!(
            state
                .agent_model_providers
                .iter()
                .any(|provider| provider.slug == "anthropic")
        );

        state.agent_soul_draft = TextEdit::new("Research only the primary sources.");
        assert!(state.agent_soul_dirty());
        state.cancel_agent_soul();
        assert!(!state.agent_soul_dirty());
        assert!(state.agent_soul_draft.text.contains("# Research"));

        state.agent_soul_draft = TextEdit::new("Research only the primary sources.");
        state.save_agent_soul();
        assert_eq!(
            state.agent_soul_baseline,
            "Research only the primary sources."
        );
        assert!(state.agent_error.is_none());

        state.set_agent_section(AgentSection::Model);
        assert_eq!(state.agent_section, AgentSection::Model);
        state.choose_agent_model("anthropic", "claude-opus-4.1");
        let research = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert_eq!(research.provider.as_deref(), Some("anthropic"));
        assert_eq!(research.model.as_deref(), Some("claude-opus-4.1"));

        state.select_agent_for_settings("default");
        assert_eq!(state.agent_section, AgentSection::General);
        assert_eq!(state.agent_soul_draft.text, state.agent_soul_baseline);
        assert!(state.agent_soul_baseline.contains("# Hermes"));
        assert!(state.agent_model_providers.is_empty());
        assert!(state.pending_agent_model_confirmation.is_none());

        // Returning to the edited agent keeps the saved per-profile SOUL.md.
        state.select_agent_for_settings("research");
        assert_eq!(
            state.agent_soul_baseline,
            "Research only the primary sources."
        );
        assert!(!state.agent_soul_dirty());
    }

    #[test]
    fn agent_management_validates_names_protects_defaults_and_switches_default_in_demo() {
        let mut state = State::demo_scene("agents");
        state.select_agent_for_settings("default");
        state.make_default_agent();
        assert!(state.is_default_agent("default"));
        state.open_delete_agent_dialog();
        assert_eq!(state.agent_dialog, AgentDialog::None);
        assert!(
            state
                .agent_error
                .as_deref()
                .unwrap_or("")
                .contains("cannot be deleted")
        );

        state.select_agent_for_settings("research");
        state.open_create_agent_dialog(None);
        assert_eq!(state.agent_dialog, AgentDialog::Create);
        assert_eq!(state.agent_dialog_clone_from.as_deref(), Some("default"));
        state.agent_dialog_name = TextEdit::new("Invalid Name");
        state.submit_agent_dialog();
        assert_eq!(state.agent_dialog, AgentDialog::Create);
        assert!(state.agent_error.is_some());
        state.agent_dialog_name = TextEdit::new("research");
        state.submit_agent_dialog();
        assert!(
            state
                .agent_error
                .as_deref()
                .unwrap_or("")
                .contains("already exists")
        );
        state.select_agent_clone_source(None);
        state.agent_dialog_name = TextEdit::new("scout");
        state.agent_dialog_soul = TextEdit::new("You are Scout.");
        state.submit_agent_dialog();
        assert!(state.profiles.iter().any(|row| row.name == "scout"));
        assert_eq!(state.agent_settings_profile.as_deref(), Some("scout"));
        assert_eq!(state.agent_dialog, AgentDialog::None);
        assert_eq!(
            state.demo_agent_souls.get("scout").map(String::as_str),
            Some("You are Scout.")
        );

        state.open_delete_agent_dialog();
        assert_eq!(state.agent_dialog, AgentDialog::Delete);
        state.cancel_agent_dialog();
        assert_eq!(state.agent_dialog, AgentDialog::None);
        state.open_delete_agent_dialog();
        state.submit_agent_dialog();
        assert!(state.profiles.iter().all(|row| row.name != "scout"));
        assert!(state.agent_error.is_none());

        state.select_agent_for_settings("research");
        state.make_default_agent();
        assert!(state.is_default_agent("research"));
        state.open_delete_agent_dialog();
        assert_eq!(state.agent_dialog, AgentDialog::None);
        assert!(state.is_default_agent("research"));

        // Rename moves a non-builtin profile and keeps the default preference pointed at it.
        state.open_rename_agent_dialog();
        state.agent_dialog_name = TextEdit::new("research-2");
        state.submit_agent_dialog();
        assert!(state.profiles.iter().all(|row| row.name != "research"));
        assert!(state.profiles.iter().any(|row| row.name == "research-2"));
        assert_eq!(state.default_profile.as_deref(), Some("research-2"));
        assert_eq!(state.agent_settings_profile.as_deref(), Some("research-2"));
        // Rename keeps the builtin default agent's canonical id.
        state.select_agent_for_settings("default");
        state.open_rename_agent_dialog();
        state.agent_dialog_name = TextEdit::new("Hermes Prime");
        state.submit_agent_dialog();
        let default = state
            .profiles
            .iter()
            .find(|row| row.name == "default")
            .unwrap();
        assert_eq!(default.display_name, "Hermes Prime");
        assert_eq!(profile_label_for(default), "Hermes Prime");
    }

    #[test]
    fn preferences_default_profile_applies_when_no_active_profile_is_saved() {
        let mut state = State::demo_scene("empty");
        state.default_profile = Some("research".to_owned());
        state.apply_preferences(crate::preferences::Preferences {
            active_profile: None,
            default_profile: Some("research".to_owned()),
            ..crate::preferences::Preferences::default()
        });
        assert_eq!(state.profile, "research");
        let prefs = crate::preferences::Preferences::from_state(
            "karolina",
            Some("research"),
            Some(true),
            None,
            "high",
            false,
            ToolActionPreview::Separate,
            true,
        );
        assert_eq!(prefs.active_profile.as_deref(), Some("karolina"));
        assert_eq!(prefs.default_profile.as_deref(), Some("research"));
    }

    #[test]
    fn settings_panel_resets_section_and_search_when_opened() {
        let mut state = State::demo_scene("empty");
        state.settings_section = SettingsSection::Privacy;
        state.settings_search = TextEdit::new("cache");
        state.toggle_settings();
        assert!(state.settings_open);
        assert_eq!(state.settings_section, SettingsSection::Preferences);
        assert!(state.settings_search.text.is_empty());
        state.set_settings_section(SettingsSection::Models);
        assert_eq!(state.settings_section, SettingsSection::Models);
        state.toggle_settings();
        assert!(!state.settings_open);
        assert!(state.settings_search.text.is_empty());
        state.agents_open = true;
        state.toggle_settings();
        assert!(state.settings_open);
        assert!(
            !state.agents_open,
            "opening settings replaces an open agents page"
        );
    }

    #[test]
    fn agent_description_and_capabilities_edit_in_demo() {
        let mut state = State::demo_scene("agents");
        assert_eq!(state.agent_description_baseline, "Research and summaries");
        state.agent_description_draft = TextEdit::new("Finds primary sources.");
        assert!(state.agent_description_dirty());
        state.cancel_agent_description();
        assert!(!state.agent_description_dirty());
        assert_eq!(state.agent_description_draft.text, "Research and summaries");

        state.agent_description_draft = TextEdit::new("Finds primary sources.");
        state.save_agent_description();
        let research = state
            .profiles
            .iter()
            .find(|row| row.name == "research")
            .unwrap();
        assert_eq!(research.description, "Finds primary sources.");
        assert_eq!(
            state
                .agent_describe
                .as_ref()
                .map(|desc| desc.description.as_str()),
            Some("Finds primary sources.")
        );
        assert_eq!(state.agent_description_baseline, "Finds primary sources.");
        assert!(!state.agent_description_dirty());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("description saved")
        );

        assert_eq!(state.agent_disabled_skills_baseline, ["browser"]);
        assert!(!state.agent_describe.as_ref().unwrap().skills[0].enabled);
        state.toggle_agent_skill(0);
        assert!(state.agent_skills_dirty());
        state.cancel_agent_skills();
        assert!(!state.agent_skills_dirty());
        state.toggle_agent_skill(0);
        assert!(state.agent_skills_dirty());
        state.save_agent_skills();
        assert!(state.agent_describe.as_ref().unwrap().skills[0].enabled);
        assert!(!state.agent_skills_dirty());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("skills updated")
        );

        assert!(!state.agent_describe.as_ref().unwrap().toolsets_pinned);
        assert!(!state.effective_toolset_enabled(3));
        state.toggle_agent_toolset(3);
        assert!(state.agent_toolsets_dirty());
        assert!(state.effective_toolset_enabled(3));
        state.save_agent_toolsets();
        assert!(state.agent_describe.as_ref().unwrap().toolsets_pinned);
        assert!(state.agent_describe.as_ref().unwrap().toolsets[3].enabled);
        assert!(!state.agent_toolsets_dirty());
        state.reset_agent_toolsets_to_default();
        assert!(state.agent_toolsets_dirty());
        state.save_agent_toolsets();
        assert!(!state.agent_describe.as_ref().unwrap().toolsets_pinned);
        assert!(!state.agent_describe.as_ref().unwrap().toolsets[3].enabled);
        assert!(!state.agent_toolsets_dirty());

        assert_eq!(state.agent_mcp_enabled_baseline, ["github"]);
        state.toggle_agent_mcp(1);
        assert!(state.agent_mcp_dirty());
        state.save_agent_mcp();
        assert!(state.agent_describe.as_ref().unwrap().mcp_servers[1].enabled);
        assert!(!state.agent_mcp_dirty());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("MCP servers updated")
        );
    }

    #[test]
    fn agent_config_sections_edit_persist_and_validate_in_demo() {
        let mut state = State::demo_scene("agents");
        state.set_agent_section(AgentSection::Chat);
        assert!(!state.agent_config_loading);
        assert_eq!(state.agent_config_for.as_deref(), Some("research"));
        assert_eq!(
            state.agent_config_values.get("display.personality"),
            Some(&json!("default"))
        );
        assert_eq!(
            state.agent_config_values.get("display.show_reasoning"),
            Some(&json!(true))
        );
        assert!(!state.agent_config_dirty());

        state.toggle_agent_config_bool("display.show_reasoning");
        assert!(state.agent_config_dirty());
        state.cancel_agent_config();
        assert!(!state.agent_config_dirty());
        assert_eq!(
            state.agent_config_drafts.get("display.show_reasoning"),
            Some(&json!(true))
        );

        state.toggle_agent_config_bool("display.show_reasoning");
        state.toggle_agent_config_select("display.personality");
        state.set_agent_config_option("display.personality", "concise");
        assert_eq!(
            state.agent_config_drafts.get("display.personality"),
            Some(&json!("concise"))
        );
        state.save_agent_config();
        assert_eq!(
            state.agent_config_values.get("display.personality"),
            Some(&json!("concise"))
        );
        assert_eq!(
            state.agent_config_values.get("display.show_reasoning"),
            Some(&json!(false))
        );
        assert!(!state.agent_config_dirty());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("configuration saved")
        );

        state.set_agent_section(AgentSection::Memory);
        state
            .agent_config_text
            .get_mut("compression.protect_last_n")
            .unwrap()
            .text = "12".to_owned();
        assert!(state.agent_config_dirty());
        state.save_agent_config();
        assert_eq!(
            state.agent_config_values.get("compression.protect_last_n"),
            Some(&json!(12))
        );

        state
            .agent_config_text
            .get_mut("compression.threshold")
            .unwrap()
            .text = "not-a-number".to_owned();
        state.save_agent_config();
        assert!(
            state
                .agent_error
                .as_deref()
                .unwrap_or("")
                .contains("Enter a number for Compression threshold")
        );
        assert_eq!(
            state.agent_config_values.get("compression.threshold"),
            Some(&json!(0.85))
        );
        assert!(state.agent_config_dirty());
        state.cancel_agent_config();
        assert!(state.agent_error.is_none());
        assert!(!state.agent_config_dirty());

        state.set_agent_section(AgentSection::Safety);
        state
            .agent_config_text
            .get_mut("command_allowlist")
            .unwrap()
            .text = "git status\n cargo test \n\n".to_owned();
        state.save_agent_config();
        assert_eq!(
            state.agent_config_values.get("command_allowlist"),
            Some(&json!(["git status", "cargo test"]))
        );

        // Saved demo edits stay with the profile when another agent is selected and back.
        state.select_agent_for_settings("default");
        state.set_agent_section(AgentSection::Memory);
        assert_eq!(
            state.agent_config_values.get("compression.protect_last_n"),
            Some(&json!(20))
        );
        state.select_agent_for_settings("research");
        state.set_agent_section(AgentSection::Memory);
        assert_eq!(
            state.agent_config_values.get("compression.protect_last_n"),
            Some(&json!(12))
        );
        assert_eq!(
            state
                .agent_config_text
                .get("compression.protect_last_n")
                .map(|edit| edit.text.as_str()),
            Some("12")
        );
    }

    #[test]
    fn new_chat_clears_reconnect_event_buffering() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.buffering_events = true;
        state.buffered_events.push_back(GatewayEvent::new(
            "message.delta",
            Some("rt-1"),
            json!({"text": "stale"}),
        ));
        state.new_chat();
        assert!(!state.buffering_events);
        assert!(state.buffered_events.is_empty());
    }

    #[test]
    fn progressive_transcript_window_aligns_groups_and_reveals_all_chunks() {
        let mut state = State::demo_scene("empty");
        state.selected = Some("demo-rust".to_owned());
        for index in 0..20 {
            state
                .timeline
                .add_user_message(&format!("Question {index}"), None);
            state.timeline.apply_event(&GatewayEvent::new(
                "message.complete",
                Some("demo-runtime"),
                json!({"text": format!("Answer {index}")}),
            ));
        }
        let total = state.timeline.entries().len();
        assert_eq!(total, 40);
        state.seed_transcript_render_window();
        let mut start = state.transcript_render_start();
        assert_eq!(start, total - TRANSCRIPT_RENDER_TAIL_ENTRIES);
        let mut steps = 0;
        while start > 0 {
            assert!(state.advance_transcript_render_window());
            let next = state.transcript_render_start();
            assert!(next < start);
            start = next;
            steps += 1;
        }
        assert!(!state.advance_transcript_render_window());
        assert!(steps >= 2);

        // A window boundary inside a contiguous run of tool/thought entries backs up to the
        // group's start instead of splitting it into two partial groups.
        state.timeline = Timeline::new();
        state.timeline.add_user_message("Before tools", None);
        for index in 0..4 {
            state.timeline.apply_event(&GatewayEvent::new(
                "tool.start",
                Some("demo-runtime"),
                json!({"tool_id": format!("align-tool-{index}"), "name": "read_file", "context": "file"}),
            ));
        }
        state.timeline.add_user_message("After tools", None);
        let entries = state.timeline.entries();
        assert_eq!(entries.len(), 6);
        let aligned = State::align_transcript_window_start(entries, 3);
        assert_eq!(
            aligned, 1,
            "boundary inside the tool run backs up to entry 1"
        );
        assert_eq!(State::align_transcript_window_start(entries, 5), 5);

        state.seed_transcript_render_window();
        assert_eq!(state.transcript_render_start(), 0);
        state.new_chat();
        assert_eq!(state.transcript_render_start(), 0);
        assert!(!state.transcript_render_scheduled);
    }

    #[test]
    fn sidebar_image_tabs_store_origin_and_handle_reload_and_unavailable_sources() {
        let mut state = State::new(Endpoint::default(), None);
        state.selected = Some("session-a".to_owned());
        state.runtime_session = Some("runtime-a".to_owned());
        state.profile = "profile-a".to_owned();
        let url = "https://host.example/render?id=1";
        let index = state.add_right_sidebar_image(url);
        match &state.right_sidebar_tabs()[index] {
            RightSidebarTab::Image {
                source,
                session_id,
                profile,
                ..
            } => {
                assert_eq!(source, url);
                assert_eq!(session_id.as_deref(), Some("session-a"));
                assert_eq!(profile, "profile-a");
            }
            other => panic!("expected image tab, got {other:?}"),
        }
        // External URLs without an image extension still enter media sync and reload.
        state.clear_media_cache();
        assert!(
            state.media.contains(url),
            "external URL tab must be marked loading, not stuck forever"
        );
        match state.media.get(url).map(|entry| &entry.status) {
            Some(crate::media::MediaStatus::Loading) => {}
            _ => panic!("expected loading external image"),
        }

        // Switching session/profile does not change the tab's stored fetch scope.
        state.selected = Some("session-b".to_owned());
        state.runtime_session = Some("runtime-b".to_owned());
        state.profile = "profile-b".to_owned();
        state.clear_media_cache();
        match &state.right_sidebar_tabs()[index] {
            RightSidebarTab::Image {
                session_id,
                profile,
                ..
            } => {
                assert_eq!(session_id.as_deref(), Some("session-a"));
                assert_eq!(profile, "profile-a");
            }
            other => panic!("expected image tab, got {other:?}"),
        }
        assert!(state.media.contains(url));

        // A composer-local attachment key cannot be re-fetched and must become a readable error.
        let attachment_index = state.add_right_sidebar_image("attachment:7");
        match &state.right_sidebar_tabs()[attachment_index] {
            RightSidebarTab::Image {
                source,
                session_id,
                profile,
                ..
            } => {
                assert_eq!(source, "attachment:7");
                assert_eq!(session_id.as_deref(), Some("session-b"));
                assert_eq!(profile, "profile-b");
            }
            other => panic!("expected image tab, got {other:?}"),
        }
        match state.media.get("attachment:7").map(|entry| &entry.status) {
            Some(crate::media::MediaStatus::Failed(message)) => {
                assert!(
                    message.contains("unavailable"),
                    "unexpected error: {message}"
                );
            }
            _ => panic!("expected failed unavailable image"),
        }
    }

    #[test]
    fn clarify_request_deduplicates_open_queued_and_settled_prompts() {
        let mut state = live_state("rt-1", 3);
        state.selected = Some("stored-1".to_owned());
        state.handle_event(clarify_event("dup-open", "First?"));
        state.handle_event(clarify_event("queued", "Second?"));
        state.handle_event(clarify_event("dup-open", "Duplicate open?"));
        state.handle_event(clarify_event("queued", "Duplicate queued?"));
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("dup-open")
        );
        assert_eq!(
            state
                .pending_clarify
                .as_ref()
                .map(|p| p.questions[0].question.as_str()),
            Some("First?"),
            "duplicate must not replace the open card"
        );
        assert_eq!(state.pending_clarifies.len(), 1);
        assert_eq!(state.pending_clarifies[0].prompt_id, "queued");
        assert_eq!(state.pending_clarifies[0].questions[0].question, "Second?");

        state.handle_event(GatewayEvent {
            kind: "clarify.settled".to_owned(),
            session_id: Some("rt-1".to_owned()),
            payload: json!({"prompt_id": "dup-open"}),
            ..GatewayEvent::default()
        });
        state.handle_event(clarify_event("dup-open", "After settle?"));
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("queued"),
            "settled prompt must not reopen"
        );
        assert!(state.pending_clarifies.is_empty());
    }
    #[test]
    fn clarify_batch_skips_already_locked_questions_and_tracks_partial_success() {
        let batch_prompt: ClarifyPrompt = serde_json::from_value(json!({
            "kind": "clarify",
            "prompt_id": "batch-locks",
            "execution_generation": 3,
            "questions": [
                {"qid": "q1", "question": "Locked already?", "choices": ["a", "b"]},
                {"qid": "q2", "question": "Needs lock?", "choices": ["c", "d"]}
            ],
            "answers": {"q1": "a"}
        }))
        .unwrap();
        let mut pending = PendingClarify::new(
            ClarifyReply::Canonical {
                prompt_id: "batch-locks".to_owned(),
                execution_generation: 3,
                runtime: "rt-1".to_owned(),
            },
            batch_prompt,
        );
        assert!(pending.batch);
        assert!(pending.locked_qids.contains("q1"));
        assert!(!pending.locked_qids.contains("q2"));

        let answers = vec![
            ("q1".to_owned(), Some("a".to_owned())),
            ("q2".to_owned(), Some("c".to_owned())),
        ];
        let locks = pending_clarify_locks(&answers, &pending.locked_qids);
        assert_eq!(locks.len(), 1);
        assert_eq!(locks[0].0, "q2");

        // After the gateway accepts q2, a retry must not lock either question again.
        pending.locked_qids.insert("q2".to_owned());
        assert!(pending_clarify_locks(&answers, &pending.locked_qids).is_empty());
    }

    #[test]
    fn successful_rollback_refreshes_list_and_reloads_rewound_history() {
        let mut state = live_state("rt-1", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());

        // Restore without history removal still refreshes checkpoints.
        state.apply_rollback_restore_outcome(
            "abc123",
            None,
            Ok(RollbackRestoreResult {
                success: true,
                restored_to: Some("abc123".to_owned()),
                history_removed: Some(0),
                ..RollbackRestoreResult::default()
            }),
        );
        assert!(state.rollback_restore.is_some());
        assert!(state.note.as_deref().unwrap_or("").contains("Restored"));
        assert!(!state.rollback_refresh_after_resume);

        // Rewound history schedules a fresh resume and a post-resume checkpoint refresh.
        let before_seq = state.history_seq;
        state.apply_rollback_restore_outcome(
            "def456",
            None,
            Ok(RollbackRestoreResult {
                success: true,
                restored_to: Some("def456".to_owned()),
                history_removed: Some(3),
                ..RollbackRestoreResult::default()
            }),
        );
        assert!(state.rollback_refresh_after_resume);
        // Without a live client/handle resume_active_session cannot spawn, so the flag remains
        // armed and the restore note survives.
        assert_eq!(state.history_seq, before_seq);
        assert!(state.note.as_deref().unwrap_or("").contains("def456"));
    }

    #[test]
    fn slash_results_do_not_overwrite_draft_changed_in_flight() {
        let mut state = State::demo_scene("empty");
        state.slash_expected_draft = String::new();
        state.draft = TextEdit::new("user is typing");
        state.apply_slash_result(SlashExecResult {
            kind: Some("prefill".to_owned()),
            message: Some("/model anthropic".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(state.draft.text, "user is typing");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("composer changed")
        );

        state.draft = TextEdit::new("still typing");
        state.apply_slash_result(SlashExecResult {
            kind: Some("send".to_owned()),
            message: Some("prompt from command".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(state.draft.text, "still typing");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("composer changed")
        );

        state.draft = TextEdit::new("typing alias");
        state.apply_slash_result(SlashExecResult {
            kind: Some("alias".to_owned()),
            target: Some("/compact".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(state.draft.text, "typing alias");

        // Unchanged expected draft still applies normally.
        let mut unchanged = State::demo_scene("empty");
        unchanged.slash_expected_draft = "expected".to_owned();
        unchanged.draft = TextEdit::new("expected");
        unchanged.apply_slash_result(SlashExecResult {
            kind: Some("prefill".to_owned()),
            message: Some("/model anthropic".to_owned()),
            ..SlashExecResult::default()
        });
        assert_eq!(unchanged.draft.text, "/model anthropic");

        // A send directive while busy queues instead of leaving the message stranded in the draft.
        let mut busy = State::demo_scene("empty");
        busy.busy = true;
        busy.slash_expected_draft = String::new();
        busy.apply_slash_result(SlashExecResult {
            kind: Some("send".to_owned()),
            message: Some("queued from slash".to_owned()),
            ..SlashExecResult::default()
        });
        assert!(busy.draft.text.is_empty());
        assert!(
            busy.note
                .as_deref()
                .unwrap_or("")
                .contains("queued from slash")
        );
    }

    #[test]
    fn active_subscription_fallback_matches_the_exact_runtime_id() {
        let mut state = State::new(Endpoint::default(), None);
        state.phase = Phase::Ready;
        state.selected = Some("stored-b".to_owned());
        state.active_session_items = vec![SessionActiveItem {
            id: "rt-a".to_owned(),
            session_key: "sub-a".to_owned(),
            current: true,
            ..SessionActiveItem::default()
        }];
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "rt-b",
            "stored_session_id": "stored-b",
            "messages": [],
            "running": false
        }))
        .unwrap();
        state.apply_resumed_session(snapshot, "stored-b");
        assert_eq!(state.current_active.as_deref(), Some("stored-b"));
        assert_eq!(
            state.active_sessions["stored-b"].subscription_id, "rt-b",
            "current=true item for another runtime must not leak its subscription"
        );
        state.apply_active_list(SessionActiveListResult {
            sessions: vec![SessionActiveItem {
                id: "rt-a".to_owned(),
                session_key: "sub-a".to_owned(),
                current: true,
                ..SessionActiveItem::default()
            }],
        });
        assert_eq!(
            state.active_sessions["stored-b"].subscription_id, "rt-b",
            "active list matching must use the runtime id only"
        );
    }
    #[test]
    fn background_title_and_list_events_survive_the_active_session_filter() {
        let mut state = live_state("rt-active", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-a".to_owned());
        state.sessions = vec![
            SessionRow {
                id: "stored-a".to_owned(),
                title: "A".to_owned(),
                ..SessionRow::default()
            },
            SessionRow {
                id: "stored-b".to_owned(),
                title: "B old".to_owned(),
                ..SessionRow::default()
            },
        ];
        state.handle_event(GatewayEvent {
            kind: "session.title".to_owned(),
            session_id: Some("stored-b".to_owned()),
            payload: json!({"session_id": "stored-b", "title": "B updated"}),
            ..GatewayEvent::default()
        });
        assert_eq!(
            state
                .sessions
                .iter()
                .find(|row| row.id == "stored-a")
                .map(|row| row.title.as_str()),
            Some("A"),
            "background title must not overwrite the selected row"
        );
        assert_eq!(
            state
                .sessions
                .iter()
                .find(|row| row.id == "stored-b")
                .map(|row| row.title.as_str()),
            Some("B updated")
        );

        // A background sessions.changed event is not filtered before the inner handler.
        let before = state.sessions_seq;
        state.handle_event(GatewayEvent {
            kind: "sessions.changed".to_owned(),
            session_id: Some("rt-background".to_owned()),
            payload: json!({}),
            ..GatewayEvent::default()
        });
        // refresh_sessions bumps the sequence only once it can request; either way the event
        // was not dropped by the transcript filter (no panic and title state remains).
        assert!(state.sessions_seq >= before);

        // A transcript event for another session is still ignored.
        state.timeline = Timeline::new();
        state.handle_event(GatewayEvent {
            kind: "message.delta".to_owned(),
            session_id: Some("rt-other".to_owned()),
            execution_generation: Some(2),
            payload: json!({"text": "leak"}),
            ..GatewayEvent::default()
        });
        assert!(state.timeline.is_empty());
    }

    #[test]
    fn session_open_falls_back_to_resume_when_activate_is_missing() {
        let mut calls = Vec::new();
        let (result, unavailable) =
            request_session_snapshot("stored-1", false, |method, params| {
                calls.push((method.to_owned(), params));
                match method {
                    "session.activate" => Err(ProtocolError::rpc(-32601, "Method not found", None)),
                    "session.resume" => Ok(json!({
                        "session_id": "rt-1",
                        "stored_session_id": "stored-1",
                        "messages": [],
                        "running": false,
                        "execution_generation": 2,
                        "revision": 4
                    })),
                    other => Err(ProtocolError::Config(format!("unexpected {other}"))),
                }
            });
        assert!(unavailable);
        let snapshot = result.expect("resume fallback succeeds");
        assert_eq!(snapshot.session_id, "rt-1");
        assert_eq!(
            calls
                .iter()
                .map(|(method, _)| method.as_str())
                .collect::<Vec<_>>(),
            ["session.activate", "session.resume"]
        );

        // Once activate is known missing, a later open skips straight to session.resume.
        let mut later_calls = Vec::new();
        let (result, unavailable) =
            request_session_snapshot("stored-2", true, |method, _params| {
                later_calls.push(method.to_owned());
                match method {
                    "session.resume" => Ok(json!({
                        "session_id": "rt-2",
                        "stored_session_id": "stored-2"
                    })),
                    other => Err(ProtocolError::Config(format!("unexpected {other}"))),
                }
            });
        assert!(unavailable);
        assert_eq!(result.expect("resumed").session_id, "rt-2");
        assert_eq!(later_calls, ["session.resume"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn state_connection_registry_holds_two_profiles_and_rekeys_active_one() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;
        use tokio_tungstenite::tungstenite::Message;

        async fn next_json(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        ) -> serde_json::Value {
            loop {
                let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .expect("mock gateway timed out")
                    .expect("mock socket ended")
                    .expect("socket error");
                if let Message::Text(text) = message {
                    return serde_json::from_str(text.as_str()).unwrap();
                }
            }
        }

        async fn send_json(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            value: serde_json::Value,
        ) {
            ws.send(Message::Text(value.to_string().into()))
                .await
                .unwrap();
        }

        async fn handshake(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
            send_json(
                ws,
                json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready","payload":{}}}),
            )
            .await;
            let caps = next_json(ws).await;
            assert_eq!(caps["method"], "client.capabilities");
            send_json(
                ws,
                json!({"jsonrpc":"2.0","id":caps["id"],"result":{"server_requests":[]}}),
            )
            .await;
        }

        let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = listener_b.local_addr().unwrap();

        let server_a = tokio::spawn(async move {
            let (stream, _) = listener_a.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            handshake(&mut ws).await;
            let info = next_json(&mut ws).await;
            assert_eq!(info["method"], "session.info");
            assert_eq!(info["params"]["profile"], "renamed");
            send_json(
                &mut ws,
                json!({"jsonrpc":"2.0","id":info["id"],"result":{"connection":"A"}}),
            )
            .await;
            let _ = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        });
        let server_b = tokio::spawn(async move {
            let (stream, _) = listener_b.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            handshake(&mut ws).await;
            let info = next_json(&mut ws).await;
            assert_eq!(info["method"], "session.info");
            assert_eq!(info["params"]["profile"], "personal");
            send_json(
                &mut ws,
                json!({"jsonrpc":"2.0","id":info["id"],"result":{"connection":"B"}}),
            )
            .await;
            let _ = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        });

        let mut state = State::new(Endpoint::default(), None);
        state.demo = true;
        state.profile = "work".to_owned();
        let target_a = hermes_protocol::resolve_remote(&format!("ws://{addr_a}"), None).unwrap();
        let target_b = hermes_protocol::resolve_remote(&format!("ws://{addr_b}"), None).unwrap();
        let info_a = state
            .connections
            .connect("work", "karolina", target_a, ClientIdentity::default())
            .unwrap();
        let info_b = state
            .connections
            .connect("personal", "personal", target_b, ClientIdentity::default())
            .unwrap();
        assert_eq!(info_a.profile, "karolina");
        assert_eq!(info_b.profile, "personal");
        assert_eq!(state.connections.keys(), ["personal", "work"]);
        state.connection_key = Some("work".to_owned());
        state.client = state.connections.client("work");

        // Switching the active Hermes profile rekeys only that connection; the second profile
        // remains live and independent in the registry.
        state.select_profile("renamed");
        assert_eq!(state.connection_key.as_deref(), Some("renamed"));
        assert_eq!(state.connections.keys(), ["personal", "renamed"]);
        assert_eq!(
            state.connections.info("renamed").unwrap().profile,
            "renamed"
        );
        assert_eq!(
            state.connections.info("personal").unwrap().profile,
            "personal"
        );
        let from_a = state
            .connections
            .request("renamed", "session.info", json!({"session_id": "a"}))
            .unwrap();
        let from_b = state
            .connections
            .request("personal", "session.info", json!({"session_id": "b"}))
            .unwrap();
        assert_eq!(from_a["connection"], "A");
        assert_eq!(from_b["connection"], "B");

        // Registry metadata drives State: local HTTP/origin and session routes live in the
        // registry entry, never in parallel State fields, and an unknown profile never borrows
        // the active connection or `State.endpoint`.
        assert!(state.connections.set_route(
            "renamed",
            Endpoint::LocalAttach { hermes_bin: None },
            Some(hermes_protocol::LocalGatewayAccess {
                api_origin: "http://127.0.0.1:8765".to_owned(),
                profile_id: "/home/u/.hermes".to_owned(),
                instance_id: "inst-state".to_owned(),
                control_home: None,
            }),
        ));
        assert_eq!(state.api_origin().as_deref(), Some("http://127.0.0.1:8765"));
        assert!(state.connections.has_local_http("renamed"));
        let renamed_route = state.route_for_media_profile("renamed").unwrap();
        assert_eq!(renamed_route.key(), "renamed");
        assert!(renamed_route.has_local_http());
        assert!(renamed_route.local_rest_allowed(None, None));

        let active_endpoint = Endpoint::Remote {
            url: "https://active.invalid".to_owned(),
            token: Some("active-endpoint-secret".to_owned()),
            headers: BTreeMap::new(),
        };
        state.endpoint = active_endpoint;
        let personal_route = state.route_for_media_profile("personal").unwrap();
        assert_eq!(personal_route.key(), "personal");
        assert_ne!(personal_route.key(), "renamed");
        assert!(
            state.route_for_media_profile("inactive-missing").is_none(),
            "inactive media must not fall back to the active route or State.endpoint"
        );
        assert_eq!(
            state.route_for_profile("inactive-missing").unwrap().key(),
            "renamed"
        );
        assert!(
            !format!("{:?}", personal_route).contains("personal-secret")
                && !format!("{:?}", state.connections.info("personal").unwrap())
                    .contains("personal-secret")
        );

        state.connections.clear();
        state.client = None;
        server_a.await.unwrap();
        server_b.await.unwrap();
    }

    #[test]
    fn queued_server_requests_open_in_order_after_the_current_card() {
        let mut state = State::demo_scene("empty");
        state.runtime_session = Some("rt-1".to_owned());
        for (id, method, params) in [
            (
                "s1",
                "secret",
                json!({"session_id":"rt-1","env_var":"A","prompt":"First"}),
            ),
            (
                "s2",
                "connection",
                json!({"session_id":"rt-1","message":"Second"}),
            ),
        ] {
            state.handle_notice(Notice::ServerRequest {
                id: json!(id),
                method: method.to_owned(),
                params,
            });
        }
        assert_eq!(
            state.pending_server_request.as_ref().map(|p| p.id.clone()),
            Some(json!("s1"))
        );
        assert_eq!(state.queued_server_requests.len(), 1);
        state.skip_server_request();
        assert_eq!(
            state.pending_server_request.as_ref().map(|p| p.id.clone()),
            Some(json!("s2"))
        );
        assert!(state.queued_server_requests.is_empty());
        state.skip_server_request();
        assert!(state.pending_server_request.is_none());
    }

    #[test]
    fn server_request_queue_dedupes_ids_and_isolates_sessions() {
        let mut state = State::demo_scene("empty");
        state.runtime_session = Some("rt-1".to_owned());
        state.handle_notice(Notice::ServerRequest {
            id: json!("s1"),
            method: "secret".to_owned(),
            params: json!({"session_id":"rt-1","env_var":"A","prompt":"First"}),
        });
        state.handle_notice(Notice::ServerRequest {
            id: json!("s2"),
            method: "connection".to_owned(),
            params: json!({"session_id":"rt-1","message":"Second"}),
        });
        assert_eq!(
            state.pending_server_request.as_ref().map(|p| p.id.clone()),
            Some(json!("s1"))
        );
        assert_eq!(state.queued_server_requests.len(), 1);

        // A duplicate id replaces the existing entry instead of adding a second card.
        state.handle_notice(Notice::ServerRequest {
            id: json!("s1"),
            method: "secret".to_owned(),
            params: json!({"session_id":"rt-1","env_var":"A","prompt":"Updated"}),
        });
        state.handle_notice(Notice::ServerRequest {
            id: json!("s2"),
            method: "connection".to_owned(),
            params: json!({"session_id":"rt-1","message":"Updated second"}),
        });
        assert_eq!(state.queued_server_requests.len(), 1);
        let open = state.pending_server_request.as_ref().expect("open card");
        assert_eq!(open.card.prompt, "Updated");
        assert!(
            state.queued_server_requests[0]
                .card
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Updated second"))
        );

        // Requests from another active session never inherit the old session's cards.
        state.runtime_session = Some("rt-2".to_owned());
        state.handle_notice(Notice::ServerRequest {
            id: json!("s1"),
            method: "secret".to_owned(),
            params: json!({"session_id":"rt-1","env_var":"A","prompt":"Wrong session"}),
        });
        assert!(state.note.as_deref().unwrap_or("").contains("not active"));
        state.handle_notice(Notice::ServerRequest {
            id: json!("s3"),
            method: "connection".to_owned(),
            params: json!({"session_id":"rt-2","message":"For rt-2"}),
        });
        let open = state.pending_server_request.as_ref().expect("rt-2 card");
        assert_eq!(open.id, json!("s3"));
        assert_eq!(open.session_id.as_deref(), Some("rt-2"));
        assert!(state.queued_server_requests.is_empty());
    }

    #[test]
    fn reconnect_restores_open_requests_without_duplicates_or_wrong_session() {
        let mut state = State::demo_scene("empty");
        state.runtime_session = Some("rt-1".to_owned());
        state.handle_notice(Notice::ServerRequest {
            id: json!("s1"),
            method: "secret".to_owned(),
            params: json!({"session_id":"rt-1","env_var":"A","prompt":"First"}),
        });
        state.handle_notice(Notice::ServerRequest {
            id: json!("s2"),
            method: "connection".to_owned(),
            params: json!({"session_id":"rt-1","message":"Second"}),
        });
        state.server_request_draft = TextEdit::new("secret-draft").secure();
        let snapshot = SessionResumeResult {
            session_id: "rt-1".to_owned(),
            open_requests: vec![
                OpenRequestEntry {
                    id: "s1".to_owned(),
                    method: "secret".to_owned(),
                    params: json!({"session_id":"rt-1","env_var":"A","prompt":"First"}),
                },
                OpenRequestEntry {
                    id: "s2".to_owned(),
                    method: "connection".to_owned(),
                    params: json!({"session_id":"rt-1","message":"Second"}),
                },
                OpenRequestEntry {
                    id: "s2".to_owned(),
                    method: "connection".to_owned(),
                    params: json!({"session_id":"rt-1","message":"Duplicate"}),
                },
                OpenRequestEntry {
                    id: "other-session".to_owned(),
                    method: "connection".to_owned(),
                    params: json!({"session_id":"rt-9","message":"Wrong"}),
                },
                OpenRequestEntry {
                    id: "unknown".to_owned(),
                    method: "not.a.request".to_owned(),
                    params: json!({"session_id":"rt-1"}),
                },
            ],
            ..SessionResumeResult::default()
        };
        state.apply_resumed_session(snapshot, "stored-1");
        assert_eq!(state.runtime_session.as_deref(), Some("rt-1"));
        let open = state
            .pending_server_request
            .as_ref()
            .expect("restored open card");
        assert_eq!(open.id, json!("s1"));
        assert_eq!(state.server_request_draft.text, "secret-draft");
        assert!(state.server_request_draft.is_secure());
        assert_eq!(state.queued_server_requests.len(), 1);
        assert_eq!(state.queued_server_requests[0].id, json!("s2"));
        assert!(
            state.queued_server_requests[0]
                .card
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Second"))
        );
        assert!(!state.server_request_submitting);

        // The failed card/draft survives a socket error and a retry sends the same answer.
        state.server_request_submitting = true;
        state.finish_server_request_answer(
            &json!("s1"),
            "secret",
            Err(ProtocolError::Disconnected("socket closed".to_owned())),
        );
        let open = state
            .pending_server_request
            .as_ref()
            .expect("card restored");
        assert_eq!(open.id, json!("s1"));
        assert_eq!(state.server_request_draft.text, "secret-draft");
        assert!(state.server_request_draft.is_secure());
        assert!(!state.server_request_submitting);
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("not delivered")
        );
        let debug = format!("{:?}", state.server_request_draft);
        assert!(
            !debug.contains("secret-draft"),
            "secure draft leaked in Debug: {debug}"
        );
        assert_eq!(
            server_request_answer(&open.method, &state.server_request_draft.text, false),
            json!({"value":"secret-draft"})
        );

        // Success clears the draft and opens the next queued card with a fresh draft.
        state.finish_server_request_answer(&json!("s1"), "secret", Ok(()));
        assert_eq!(
            state.pending_server_request.as_ref().map(|p| p.id.clone()),
            Some(json!("s2"))
        );
        assert_eq!(state.server_request_draft.text, "");
        assert!(!state.server_request_draft.is_secure());
        assert!(state.queued_server_requests.is_empty());
    }

    #[test]
    fn extension_server_request_card_opens_answers_and_rejects_other_sessions() {
        let mut state = State::demo_scene("empty");
        state.selected = Some("demo-rust".to_owned());
        state.runtime_session = Some("rt-1".to_owned());
        state.handle_notice(Notice::ServerRequest {
            id: json!("secret-1"),
            method: "secret".to_owned(),
            params: json!({
                "session_id": "rt-1",
                "env_var": "API_KEY",
                "prompt": "Paste your API key"
            }),
        });
        let pending = state
            .pending_server_request
            .as_ref()
            .expect("secret card opened");
        assert_eq!(pending.method, "secret");
        assert_eq!(pending.card.title, "SECRET REQUIRED");
        assert_eq!(pending.card.prompt, "Paste your API key");
        assert!(pending.card.secret);
        state.server_request_draft = TextEdit::new("secret-value");
        state.submit_server_request();
        assert!(state.pending_server_request.is_none());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Demo: answered server request `secret`")
        );

        state.handle_notice(Notice::ServerRequest {
            id: json!("secret-2"),
            method: "secret".to_owned(),
            params: json!({"session_id": "other-session", "env_var": "OTHER", "prompt": "Nope"}),
        });
        assert!(state.pending_server_request.is_none());
        assert!(state.note.as_deref().unwrap_or("").contains("not active"));
    }

    #[test]
    fn slash_completion_offers_upstream_aliases() {
        for (alias, canonical) in [
            ("/compress", "/compact"),
            ("/title", "/rename"),
            ("/fork", "/branch"),
            ("/reset", "/new"),
        ] {
            let items = demo_slash_items(alias);
            assert!(
                items.iter().any(|item| item.text == alias),
                "missing completion for {alias} (canonical {canonical})"
            );
        }
        let local = super::local_slash_items("", None);
        for alias in ["/compress", "/title", "/fork", "/reset", "/new"] {
            assert!(
                local.iter().any(|item| item.text == alias),
                "missing local alias {alias}"
            );
        }
    }

    #[test]
    fn local_slash_commands_run_locally_before_gateway_exec() {
        let mut state = State::new(Endpoint::default(), None);
        state.demo = false;
        state.phase = Phase::Ready;
        for command in [
            "/help",
            "/undo",
            "/retry",
            "/branch",
            "/compact focus",
            "/compress focus",
            "/rename New title",
            "/title New title",
            "/fork",
            "/new",
            "/reset",
            "/archive",
            "/delete",
        ] {
            assert!(
                state.is_local_slash_command(command),
                "expected client-owned command {command}"
            );
        }
        assert!(!state.is_local_slash_command("/status"));
        assert!(!state.is_local_slash_command("/model sonnet"));

        // Local commands do not need a runtime/client/handle and run immediately.
        state.run_slash_command("/help");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Commands: /undo"),
            "unexpected note: {:?}",
            state.note
        );
        assert!(state.error.is_none());

        // Gateway commands still require an active conversation when no transport exists.
        state.note = None;
        state.run_slash_command("/status");
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Gateway commands need an active conversation"),
            "unexpected error: {:?}",
            state.error
        );
        assert!(state.note.is_none());
    }

    fn test_queued_admission(id: &str, text: &str) -> QueuedAdmission {
        QueuedAdmission {
            admission_id: id.to_owned(),
            input_id: format!("{id}-input"),
            text: text.to_owned(),
            status: "queued".to_owned(),
            execution_generation: Some(3),
            sequence: Some(1),
            controls: vec!["replace".to_owned(), "cancel".to_owned()],
            steering: false,
            automation: false,
            detached_hold: None,
            display_kind: None,
        }
    }

    #[test]
    fn profile_workspace_roundtrip_keeps_full_session_state() {
        let mut state = State::demo_scene("empty");
        state.profile = "alpha".to_owned();
        state.selected = Some("stored-a".to_owned());
        state.runtime_session = Some("rt-a".to_owned());
        state.execution_generation = Some(7);
        state.session_revision = Some(2);
        state.title = "Alpha chat".to_owned();
        state.timeline.add_user_message("Alpha question", None);
        state.timeline.push_notice("Alpha notice");
        state.draft = TextEdit::new("draft alpha");
        state.busy = true;
        state.can_stop = true;
        state.active_model = Some(ModelChoice {
            provider: "p".to_owned(),
            provider_label: "P".to_owned(),
            model: "m-a".to_owned(),
        });
        state.preferred_model = state.active_model.clone();
        state.pending_model = Some(ModelChoice {
            provider: "q".to_owned(),
            provider_label: "Q".to_owned(),
            model: "m-b".to_owned(),
        });
        state.pending_model_confirmation = Some(ModelConfirmation {
            provider: "q".to_owned(),
            provider_label: "Q".to_owned(),
            model: "m-b".to_owned(),
            message: "confirm".to_owned(),
            token: "tok".to_owned(),
        });
        state.reasoning_effort = "high".to_owned();
        state.reasoning_effort_wire = "high".to_owned();
        state.fast_mode = true;
        state.service_tier = "priority".to_owned();
        state.model_picker_open = true;
        state.model_options_open = true;
        state.model_search = TextEdit::new("search model");
        state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, demo_approval()));
        state.approval_command_draft = Some(TextEdit::new("edited command"));
        let clarify: ClarifyPrompt = serde_json::from_value(json!({
            "kind": "clarify",
            "prompt_id": "demo-clarify",
            "question": "Pick one?",
            "choices": ["a", "b"]
        }))
        .unwrap();
        state.pending_clarify = Some(PendingClarify::new(ClarifyReply::Demo, clarify));
        state
            .clarify_drafts
            .insert("demo-clarify:q".to_owned(), TextEdit::new("a"));
        state
            .queued_admissions
            .push(test_queued_admission("q-1", "queued alpha"));
        state.queue_held = true;
        state.queue_edit = Some(QueueEditState {
            admission_id: "q-1".to_owned(),
            submission_id: "sub-1".to_owned(),
            original_text: "queued alpha".to_owned(),
            draft: TextEdit::new("edited queued"),
        });
        state.pending_server_request = Some(PendingServerRequest::new(
            json!("srv-1"),
            "connection".to_owned(),
            &json!({"session_id": "rt-a", "message": "Allow?"}),
        ));
        state
            .queued_server_requests
            .push_back(PendingServerRequest::new(
                json!("srv-2"),
                "secret".to_owned(),
                &json!({"session_id": "rt-a", "env_var": "KEY", "prompt": "Value?"}),
            ));
        state.server_request_draft = TextEdit::new("server answer");
        state.session_insights_error = Some("insights failed".to_owned());
        state.subagent_error = Some("subagent failed".to_owned());
        state.rollback_error = Some("rollback failed".to_owned());
        state.workspace_move_draft = TextEdit::new("move draft");
        state.session_search = TextEdit::new("session query");
        state.session_search_hits = vec![SessionRow {
            id: "stored-a".to_owned(),
            title: "Alpha chat".to_owned(),
            ..SessionRow::default()
        }];
        state.transcript_search_open = true;
        state.transcript_search = TextEdit::new("Needle");
        state.transcript_search_hits = vec![1];
        state.transcript_search_index = 1;
        state.rename_open = true;
        state.rename_draft = TextEdit::new("renamed alpha");
        state.confirm_delete = Some("stored-a".to_owned());
        state.session_menu_open = true;
        state.editing = Some(EditingMessage {
            entry_id: "entry-1".to_owned(),
            row_id: Some(1),
        });
        state.error = Some("alpha error".to_owned());
        state.note = Some("alpha note".to_owned());

        state.switch_profile_state("beta");
        assert_eq!(state.profile, "beta");
        assert!(state.timeline.is_empty());
        assert!(state.pending_approval.is_none());
        assert!(state.pending_clarify.is_none());
        assert!(state.queued_admissions.is_empty());
        assert!(state.pending_server_request.is_none());
        assert!(state.queued_server_requests.is_empty());
        assert!(state.error.is_none());
        assert!(!state.rename_open);
        assert!(!state.transcript_search_open);
        state.draft = TextEdit::new("draft beta");
        state.selected = Some("stored-b".to_owned());

        state.switch_profile_state("alpha");
        assert_eq!(state.profile, "alpha");
        assert_eq!(state.selected.as_deref(), Some("stored-a"));
        assert_eq!(state.runtime_session.as_deref(), Some("rt-a"));
        assert_eq!(state.execution_generation, Some(7));
        assert_eq!(state.session_revision, Some(2));
        assert_eq!(state.title, "Alpha chat");
        assert_eq!(state.draft.text, "draft alpha");
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|e| e.text.contains("Alpha"))
        );
        assert_eq!(
            state
                .active_model
                .as_ref()
                .map(|choice| choice.model.as_str()),
            Some("m-a")
        );
        assert_eq!(
            state
                .pending_model
                .as_ref()
                .map(|choice| choice.model.as_str()),
            Some("m-b")
        );
        assert!(state.pending_model_confirmation.is_some());
        assert_eq!(state.reasoning_effort, "high");
        assert!(state.fast_mode);
        assert_eq!(state.service_tier, "priority");
        assert!(state.model_picker_open && state.model_options_open);
        assert!(state.pending_approval.is_some());
        assert_eq!(
            state
                .approval_command_draft
                .as_ref()
                .map(|draft| draft.text.as_str()),
            Some("edited command")
        );
        assert_eq!(
            state.pending_clarify.as_ref().map(|p| p.prompt_id.as_str()),
            Some("demo-clarify")
        );
        assert!(state.clarify_drafts.contains_key("demo-clarify:q"));
        assert_eq!(state.queued_admissions.len(), 1);
        assert_eq!(state.queued_admissions[0].text, "queued alpha");
        assert!(state.queue_held);
        assert_eq!(
            state
                .queue_edit
                .as_ref()
                .map(|edit| edit.draft.text.as_str()),
            Some("edited queued")
        );
        assert_eq!(
            state.pending_server_request.as_ref().map(|p| p.id.clone()),
            Some(json!("srv-1"))
        );
        assert_eq!(state.queued_server_requests.len(), 1);
        assert_eq!(state.server_request_draft.text, "server answer");
        assert_eq!(
            state.session_insights_error.as_deref(),
            Some("insights failed")
        );
        assert_eq!(state.subagent_error.as_deref(), Some("subagent failed"));
        assert_eq!(state.rollback_error.as_deref(), Some("rollback failed"));
        assert_eq!(state.workspace_move_draft.text, "move draft");
        assert_eq!(state.session_search.text, "session query");
        assert_eq!(state.session_search_hits.len(), 1);
        assert!(state.transcript_search_open);
        assert_eq!(state.transcript_search.text, "Needle");
        assert_eq!(state.transcript_search_hits, vec![1]);
        assert_eq!(state.transcript_search_index, 1);
        assert!(state.rename_open);
        assert_eq!(state.rename_draft.text, "renamed alpha");
        assert_eq!(state.confirm_delete.as_deref(), Some("stored-a"));
        assert!(state.session_menu_open);
        assert_eq!(
            state.editing.as_ref().map(|edit| edit.entry_id.as_str()),
            Some("entry-1")
        );
        assert_eq!(state.error.as_deref(), Some("alpha error"));
        assert_eq!(state.note.as_deref(), Some("alpha note"));

        state.switch_profile_state("beta");
        assert_eq!(state.draft.text, "draft beta");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn routed_notices_route_by_key_and_instance_to_active_or_saved_workspaces() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;
        use tokio_tungstenite::tungstenite::Message;

        async fn next_json(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        ) -> serde_json::Value {
            loop {
                let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .expect("mock gateway timed out")
                    .expect("mock socket ended")
                    .expect("socket error");
                if let Message::Text(text) = message {
                    return serde_json::from_str(text.as_str()).unwrap();
                }
            }
        }
        async fn send_json(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            value: serde_json::Value,
        ) {
            ws.send(Message::Text(value.to_string().into()))
                .await
                .unwrap();
        }
        async fn handshake(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
            send_json(
                ws,
                json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready","payload":{}}}),
            )
            .await;
            let caps = next_json(ws).await;
            assert_eq!(caps["method"], "client.capabilities");
            send_json(
                ws,
                json!({"jsonrpc":"2.0","id":caps["id"],"result":{"server_requests":[]}}),
            )
            .await;
        }
        async fn spawn_gateway(session_id: &'static str, text: &'static str) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(stream).await.unwrap();
                handshake(&mut ws).await;
                send_json(
                    &mut ws,
                    json!({"jsonrpc":"2.0","method":"event","params":{
                        "type":"message.delta","session_id":session_id,"seq":1,"payload":{"text":text}
                    }}),
                )
                .await;
                while let Ok(Some(_)) =
                    tokio::time::timeout(Duration::from_secs(5), ws.next()).await
                {}
            });
            format!("ws://{addr}")
        }

        let mut state = State::new(Endpoint::default(), None);
        state.demo = true;
        state.phase = Phase::Ready;
        state.profile = "alpha".to_owned();
        state.selected = Some("stored-a".to_owned());
        state.runtime_session = Some("rt-a".to_owned());
        state.title = "Alpha".to_owned();
        state.draft = TextEdit::new("draft-a");
        state
            .queued_admissions
            .push(test_queued_admission("q-a", "queued-a"));
        let mut beta = ProfileWorkspace {
            selected: Some("stored-b".to_owned()),
            runtime_session: Some("rt-b".to_owned()),
            title: "Beta".to_owned(),
            draft: TextEdit::new("draft-b"),
            pending_approval: Some(PendingApproval::new(ApprovalReply::Demo, demo_approval())),
            ..ProfileWorkspace::default()
        };
        beta.queued_admissions
            .push(test_queued_admission("q-b", "queued-b"));
        state.profile_workspaces.insert("beta".to_owned(), beta);
        let receiver = state.routed_notices.take().expect("routed notice receiver");

        let ws_a = spawn_gateway("rt-a", "alpha-event").await;
        let ws_b = spawn_gateway("rt-b", "beta-event").await;
        let info_a = state
            .connections
            .connect(
                "alpha",
                "alpha",
                hermes_protocol::resolve_remote(&ws_a, None).unwrap(),
                ClientIdentity::default(),
            )
            .unwrap();
        let info_b = state
            .connections
            .connect(
                "beta",
                "beta",
                hermes_protocol::resolve_remote(&ws_b, None).unwrap(),
                ClientIdentity::default(),
            )
            .unwrap();
        state.connection_key = Some("alpha".to_owned());
        state.connection_instance = Some(info_a.instance);
        state.client = state.connections.client("alpha");

        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        let mut saw_alpha = false;
        let mut saw_beta = false;
        while !(saw_alpha && saw_beta) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for routed events"
            );
            match receiver.try_recv() {
                Ok(routed) => {
                    let is_delta = matches!(
                        &routed.notice,
                        Notice::Event(event) if event.kind == "message.delta"
                    );
                    if is_delta && routed.key == "alpha" {
                        saw_alpha = true;
                    }
                    if is_delta && routed.key == "beta" {
                        saw_beta = true;
                    }
                    state.dispatch_routed_notice(routed);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("routed notice channel closed")
                }
            }
        }

        // Active UI only received alpha's event; beta's event landed in its saved workspace.
        assert_eq!(state.profile, "alpha");
        assert_eq!(state.selected.as_deref(), Some("stored-a"));
        assert_eq!(state.draft.text, "draft-a");
        assert_eq!(state.queued_admissions.len(), 1);
        assert_eq!(state.queued_admissions[0].text, "queued-a");
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("alpha-event"))
        );
        assert!(
            !state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("beta-event"))
        );
        let saved_beta = state
            .profile_workspaces
            .get("beta")
            .expect("beta workspace saved");
        assert_eq!(saved_beta.draft.text, "draft-b");
        assert_eq!(saved_beta.selected.as_deref(), Some("stored-b"));
        assert_eq!(saved_beta.queued_admissions.len(), 1);
        assert_eq!(saved_beta.queued_admissions[0].text, "queued-b");
        assert!(saved_beta.pending_approval.is_some());
        assert!(
            saved_beta
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("beta-event"))
        );
        assert!(
            !saved_beta
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("alpha-event"))
        );
        assert_eq!(saved_beta.connection_key.as_deref(), Some("beta"));
        assert_eq!(saved_beta.connection_instance, Some(info_b.instance));

        // Stale instances (old socket generations) are dropped for both active and saved routes.
        let stale_active = RoutedNotice {
            key: "alpha".to_owned(),
            profile: "alpha".to_owned(),
            instance: info_a.instance.wrapping_add(99),
            notice: Notice::Event(GatewayEvent::new(
                "message.delta",
                Some("rt-a"),
                json!({"text": "stale-alpha"}),
            )),
        };
        assert!(!state.dispatch_routed_notice(stale_active));
        let stale_beta = RoutedNotice {
            key: "beta".to_owned(),
            profile: "beta".to_owned(),
            instance: info_b.instance.wrapping_add(99),
            notice: Notice::Event(GatewayEvent::new(
                "message.delta",
                Some("rt-b"),
                json!({"text": "stale-beta"}),
            )),
        };
        assert!(!state.dispatch_routed_notice(stale_beta));
        assert!(
            !state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("stale-alpha"))
        );
        assert!(
            !state
                .profile_workspaces
                .get("beta")
                .unwrap()
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("stale-beta"))
        );

        // Switching profiles swaps the full workspaces without losing transcripts or drafts.
        state.switch_profile_state("beta");
        assert_eq!(state.profile, "beta");
        assert_eq!(state.draft.text, "draft-b");
        assert_eq!(state.queued_admissions[0].text, "queued-b");
        assert!(state.pending_approval.is_some());
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("beta-event"))
        );
        assert!(
            !state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("alpha-event"))
        );
        state.switch_profile_state("alpha");
        assert_eq!(state.draft.text, "draft-a");
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("alpha-event"))
        );
        assert!(
            !state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("beta-event"))
        );

        assert!(state.connections.remove("alpha"));
        assert!(state.connections.remove("beta"));
    }

    #[test]
    fn switching_profiles_preserves_and_restores_profile_workspaces() {
        let mut state = State::demo_scene("empty");
        state.profile = "alpha".to_owned();
        state.selected = Some("stored-a".to_owned());
        state.runtime_session = Some("rt-a".to_owned());
        state.title = "Alpha chat".to_owned();
        state.draft = TextEdit::new("draft alpha");
        state.timeline.add_user_message("Alpha question", None);
        state.timeline.push_notice("Alpha notice");

        state.switch_profile_state("beta");
        assert_eq!(state.profile, "beta");
        assert!(state.selected.is_none());
        assert!(state.timeline.is_empty());
        state.selected = Some("stored-b".to_owned());
        state.draft = TextEdit::new("draft beta");
        state.timeline.add_user_message("Beta question", None);

        state.switch_profile_state("alpha");
        assert_eq!(state.profile, "alpha");
        assert_eq!(state.selected.as_deref(), Some("stored-a"));
        assert_eq!(state.runtime_session.as_deref(), Some("rt-a"));
        assert_eq!(state.title, "Alpha chat");
        assert_eq!(state.draft.text, "draft alpha");
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|e| e.text.contains("Alpha"))
        );

        state.switch_profile_state("beta");
        assert_eq!(state.selected.as_deref(), Some("stored-b"));
        assert_eq!(state.draft.text, "draft beta");
    }
    #[test]
    fn keybinding_editor_rejects_conflicts_persists_and_resets() {
        let mut state = State::demo_scene("empty");
        assert_eq!(state.keybinding_chord(KeybindingAction::NewChat), "cmd+n");
        state.begin_keybinding_edit(KeybindingAction::NewChat);
        state.keybinding_draft = TextEdit::new("cmd+r");
        state.apply_keybinding_edit();
        assert!(
            state
                .keybinding_error
                .as_deref()
                .unwrap_or("")
                .contains("Reconnect gateway"),
            "unexpected error: {:?}",
            state.keybinding_error
        );
        assert_eq!(state.keybinding_chord(KeybindingAction::NewChat), "cmd+n");
        assert_eq!(state.keybinding_editing, Some(KeybindingAction::NewChat));

        state.keybinding_draft = TextEdit::new("Cmd + Shift + K");
        state.apply_keybinding_edit();
        assert!(state.keybinding_error.is_none());
        assert!(state.keybinding_editing.is_none());
        assert_eq!(
            state.keybinding_chord(KeybindingAction::NewChat),
            "cmd+shift+k"
        );
        assert_eq!(
            state.keybinding_action_for_event(&rune::KeyEvent {
                key: rune::Key::Command('k'),
                mods: rune::Mods::CMD | rune::Mods::SHIFT,
            }),
            Some(KeybindingAction::NewChat)
        );
        assert_eq!(state.keybinding_override_count_for_tests(), 1);

        state.reset_keybinding(KeybindingAction::NewChat);
        assert_eq!(state.keybinding_chord(KeybindingAction::NewChat), "cmd+n");
        state.begin_keybinding_edit(KeybindingAction::ZoomIn);
        state.keybinding_draft = TextEdit::new("cmd+shift+z");
        state.apply_keybinding_edit();
        assert_eq!(
            state.keybinding_chord(KeybindingAction::ZoomIn),
            "cmd+shift+z"
        );
        state.reset_all_keybindings();
        assert_eq!(state.keybinding_chord(KeybindingAction::ZoomIn), "cmd+=");
        assert_eq!(state.keybinding_override_count_for_tests(), 0);
    }

    #[test]
    fn encrypted_backup_export_import_roundtrips_preferences_and_clears_passphrase() {
        let path = std::env::temp_dir().join(format!(
            "hermes-rune-backup-state-{}.hrb",
            std::process::id()
        ));
        let mut state = State::demo_scene("empty");
        state.locale = "pl".to_owned();
        state.compact_keybindings = true;
        state.keybindings.insert(
            KeybindingAction::NewChat.id().to_owned(),
            "cmd+shift+n".to_owned(),
        );
        state.backup_path_draft = TextEdit::new(path.display().to_string());
        state.backup_passphrase_draft = TextEdit::new("correct horse battery").secure();
        state.export_encrypted_backup();
        assert!(state.backup_error.is_none(), "{:?}", state.backup_error);
        assert!(
            state
                .backup_status
                .as_deref()
                .unwrap_or("")
                .contains("exported")
        );
        assert!(state.backup_passphrase_draft.text.is_empty());
        assert!(state.backup_passphrase_draft.is_secure());
        let envelope = std::fs::read_to_string(&path).expect("backup file");
        assert!(!envelope.contains("correct horse battery"));
        assert!(!envelope.contains("compact_keybindings"));
        assert!(!envelope.contains("cmd+shift+n"));

        state.locale = "en".to_owned();
        state.compact_keybindings = false;
        state.reset_all_keybindings();
        state.backup_passphrase_draft = TextEdit::new("wrong horse battery").secure();
        state.import_encrypted_backup();
        assert!(state.backup_error.is_some());
        assert_eq!(state.locale, "en");
        assert!(state.backup_passphrase_draft.text.is_empty());

        state.backup_passphrase_draft = TextEdit::new("correct horse battery").secure();
        state.import_encrypted_backup();
        assert!(state.backup_error.is_none(), "{:?}", state.backup_error);
        assert_eq!(state.locale, "pl");
        assert!(state.compact_keybindings);
        assert_eq!(
            state.keybinding_chord(KeybindingAction::NewChat),
            "cmd+shift+n"
        );
        assert!(state.backup_passphrase_draft.text.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn billing_and_system_pages_use_operational_module_fixtures() {
        let mut state = State::demo_scene("empty");
        state.set_settings_section(SettingsSection::Billing);
        assert!(!state.billing_loading);
        assert!(state.billing_error.is_none());
        let billing = state.billing_data.as_ref().expect("billing fixture");
        assert!(billing.get("usage.summary").is_some());
        assert!(billing.get("billing.status").is_some());

        state.set_settings_section(SettingsSection::System);
        assert!(!state.system_loading);
        assert!(state.system_error.is_none());
        let system = state.system_data.as_ref().expect("system fixture");
        assert!(system.get("runtime.describe").is_some());
        assert!(system.get("logs.list").is_some());
    }
    #[test]
    fn saved_connections_add_edit_switch_delete_and_keep_secrets_in_memory() {
        let mut state = State::demo_scene("empty");
        state.open_add_connection();
        assert!(state.connection_dialog_open);
        state.connection_form_label = TextEdit::new("Office Gateway");
        state.connection_form_url = TextEdit::new("https://office.example/hermes");
        state.set_connection_form_kind("remote");
        state.set_connection_form_auth("token");
        state.connection_form_token = TextEdit::new("office-super-secret").secure();
        state.connection_form_headers =
            TextEdit::new("X-Office-Proxy: header-super-secret").secure();
        state.connection_form_profile = TextEdit::new("work");
        state.save_connection_form();
        assert!(
            state.connection_form_error.is_none(),
            "{:?}",
            state.connection_form_error
        );
        assert!(!state.connection_dialog_open);
        assert_eq!(state.saved_connections.len(), 1);
        let saved = state.saved_connections[0].clone();
        assert_eq!(saved.id, "office-gateway");
        assert_eq!(saved.label, "Office Gateway");
        assert_eq!(saved.kind, "remote");
        assert_eq!(saved.url.as_deref(), Some("https://office.example/hermes"));
        assert_eq!(saved.auth_mode, "token");
        assert_eq!(saved.default_profile.as_deref(), Some("work"));
        assert!(state.connection_form_token.text.is_empty());
        assert!(state.connection_form_headers.text.is_empty());

        // Preferences contain only safe fields; no token/header value is serialized.
        let prefs = state.build_preferences(false);
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(!json.contains("office-super-secret"));
        assert!(!json.contains("header-super-secret"));
        assert!(json.contains("Office Gateway"));
        assert_eq!(prefs.connections.len(), 1);

        // Switch uses in-memory secrets without displaying or persisting them.
        state.switch_saved_connection("office-gateway");
        assert_eq!(
            state.active_connection_id.as_deref(),
            Some("office-gateway")
        );
        match &state.endpoint {
            Endpoint::Remote {
                url,
                token,
                headers,
            } => {
                assert_eq!(url, "https://office.example/hermes");
                assert_eq!(token.as_deref(), Some("office-super-secret"));
                assert_eq!(
                    headers.get("X-Office-Proxy").map(String::as_str),
                    Some("header-super-secret")
                );
            }
            other => panic!("unexpected endpoint: {other:?}"),
        }
        let debug = format!("{:?}", state.endpoint);
        assert!(!debug.contains("office-super-secret"));
        assert!(!debug.contains("header-super-secret"));

        // Editing keeps existing secret when token/headers inputs are left blank.
        state.open_edit_connection("office-gateway");
        assert!(state.connection_form_token.text.is_empty());
        assert!(state.connection_form_token.is_secure());
        state.connection_form_label = TextEdit::new("Office Gateway 2");
        state.save_connection_form();
        assert_eq!(state.saved_connections[0].label, "Office Gateway 2");
        state.switch_saved_connection("office-gateway");
        assert!(matches!(
            &state.endpoint,
            Endpoint::Remote { token: Some(token), .. } if token == "office-super-secret"
        ));

        // Validation errors keep the dialog open and do not save.
        state.open_add_connection();
        state.connection_form_label = TextEdit::new("Bad");
        state.connection_form_url = TextEdit::new("not a url");
        state.connection_form_token = TextEdit::new("token").secure();
        state.save_connection_form();
        assert!(
            state
                .connection_form_error
                .as_deref()
                .unwrap_or("")
                .contains("Invalid gateway URL")
        );
        assert_eq!(state.saved_connections.len(), 1);
        state.set_connection_form_kind("local");
        state.save_connection_form();
        assert_eq!(state.saved_connections.len(), 2);
        let local_id = state
            .saved_connections
            .iter()
            .find(|saved| saved.label == "Bad")
            .unwrap()
            .id
            .clone();
        assert_eq!(
            state
                .saved_connections
                .iter()
                .find(|saved| saved.id == local_id)
                .unwrap()
                .kind,
            "local"
        );
        state.switch_saved_connection(&local_id);
        assert!(matches!(state.endpoint, Endpoint::LocalAttach { .. }));

        state.delete_saved_connection("office-gateway");
        assert_eq!(state.saved_connections.len(), 1);
        assert_eq!(
            state.active_connection_id.as_deref(),
            Some(local_id.as_str())
        );
        assert!(!state.connection_secrets.contains_key("office-gateway"));
        state.delete_saved_connection(&local_id);
        assert!(state.saved_connections.is_empty());
        assert!(state.active_connection_id.is_none());
    }

    #[test]
    fn import_gateway_connections_stores_secrets_in_memory_and_reports_warnings() {
        let path = std::env::temp_dir().join(format!(
            "hermes-rune-state-connections-{}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{
              "version": 2,
              "primary": "lab",
              "connections": [
                {"id": "local", "kind": "local", "label": "This device"},
                {"id": "lab", "kind": "remote", "label": "Lab", "url": "https://lab.example/hermes/", "authMode": "token", "token": {"encoding": "plain", "value": "lab-secret-token"}, "headers": {"X-Lab": "lab-header-secret"}},
                {"id": "vault", "kind": "remote", "label": "Vault", "url": "https://vault.example", "authMode": "token", "token": {"encoding": "safeStorage", "value": "opaque"}},
                {"id": "ssh", "kind": "ssh", "label": "Bastion"}
              ]
            }"#,
        )
        .unwrap();
        let mut state = State::demo_scene("empty");
        state.import_gateway_connections_from(&path);
        assert_eq!(state.saved_connections.len(), 3);
        assert!(
            state
                .connection_status
                .as_deref()
                .unwrap_or("")
                .contains("Imported 3 connection(s)")
        );
        let warning = state.connection_error.as_deref().unwrap_or("");
        assert!(warning.contains("encrypted token"), "{warning}");
        assert!(warning.contains("unsupported kind `ssh`"), "{warning}");
        let lab = state
            .saved_connections
            .iter()
            .find(|saved| saved.id == "lab")
            .unwrap();
        assert_eq!(lab.auth_mode, "token");
        let prefs_json = serde_json::to_string(&state.build_preferences(false)).unwrap();
        assert!(!prefs_json.contains("lab-secret-token"));
        assert!(!prefs_json.contains("lab-header-secret"));
        state.switch_saved_connection("lab");
        match &state.endpoint {
            Endpoint::Remote { token, headers, .. } => {
                assert_eq!(token.as_deref(), Some("lab-secret-token"));
                assert_eq!(
                    headers.get("X-Lab").map(String::as_str),
                    Some("lab-header-secret")
                );
            }
            other => panic!("unexpected endpoint: {other:?}"),
        }
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn keybinding_live_capture_normalizes_events_and_requires_modifier() {
        let mut state = State::demo_scene("empty");
        state.begin_keybinding_edit(KeybindingAction::NewChat);
        assert!(state.capture_keybinding_event(&rune::KeyEvent {
            key: rune::Key::Command('k'),
            mods: rune::Mods::CMD | rune::Mods::SHIFT,
        }));
        assert_eq!(state.keybinding_draft.text, "cmd+shift+k");
        assert!(state.keybinding_error.is_none());
        assert!(
            state
                .keybinding_status
                .as_deref()
                .unwrap_or("")
                .contains("Captured")
        );
        assert!(state.capture_keybinding_event(&rune::KeyEvent {
            key: rune::Key::Text("x".to_owned()),
            mods: rune::Mods::NONE,
        }));
        assert!(state.keybinding_draft.text.is_empty());
        assert!(state.keybinding_error.is_some());
        state.keybinding_draft = TextEdit::new("cmd+alt+k");
        state.apply_keybinding_edit();
        assert_eq!(
            state.keybinding_chord(KeybindingAction::NewChat),
            "cmd+alt+k"
        );
    }

    #[test]
    fn backup_passphrase_rotation_rewraps_file_and_clears_secrets() {
        let path =
            std::env::temp_dir().join(format!("hermes-rune-rotate-{}.hrb", std::process::id()));
        let mut state = State::demo_scene("empty");
        state.locale = "pl".to_owned();
        state.backup_path_draft = TextEdit::new(path.display().to_string());
        state.backup_passphrase_draft = TextEdit::new("old passphrase").secure();
        state.export_encrypted_backup();
        assert!(state.backup_error.is_none(), "{:?}", state.backup_error);
        let original = std::fs::read_to_string(&path).unwrap();

        state.backup_passphrase_draft = TextEdit::new("old passphrase").secure();
        state.backup_new_passphrase_draft = TextEdit::new("new passphrase").secure();
        state.rotate_backup_passphrase();
        assert!(state.backup_error.is_none(), "{:?}", state.backup_error);
        assert!(
            state
                .backup_status
                .as_deref()
                .unwrap_or("")
                .contains("rotated")
        );
        assert!(state.backup_passphrase_draft.text.is_empty());
        assert!(state.backup_new_passphrase_draft.text.is_empty());
        assert!(state.backup_passphrase_draft.is_secure());
        assert!(state.backup_new_passphrase_draft.is_secure());
        let rotated = std::fs::read_to_string(&path).unwrap();
        assert_ne!(original, rotated);
        assert!(crate::backup::decrypt_preferences(&rotated, "old passphrase").is_err());

        state.locale = "en".to_owned();
        state.backup_passphrase_draft = TextEdit::new("old passphrase").secure();
        state.import_encrypted_backup();
        assert!(state.backup_error.is_some());
        assert_eq!(state.locale, "en");
        state.backup_passphrase_draft = TextEdit::new("new passphrase").secure();
        state.import_encrypted_backup();
        assert!(state.backup_error.is_none(), "{:?}", state.backup_error);
        assert_eq!(state.locale, "pl");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn billing_and_system_collectors_use_two_mock_gateways_and_redact_secrets() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;
        use tokio_tungstenite::tungstenite::Message;

        async fn next_json(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        ) -> serde_json::Value {
            loop {
                let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .expect("mock gateway timed out")
                    .expect("mock socket ended")
                    .expect("socket error");
                if let Message::Text(text) = message {
                    return serde_json::from_str(text.as_str()).unwrap();
                }
            }
        }
        async fn send_json(
            ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            value: serde_json::Value,
        ) {
            ws.send(Message::Text(value.to_string().into()))
                .await
                .unwrap();
        }
        async fn spawn_mock(
            marker: &'static str,
            responses: Vec<(&'static str, serde_json::Value)>,
        ) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(stream).await.unwrap();
                send_json(
                    &mut ws,
                    json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready","payload":{}}}),
                )
                .await;
                let caps = next_json(&mut ws).await;
                send_json(
                    &mut ws,
                    json!({"jsonrpc":"2.0","id":caps["id"],"result":{"server_requests":[]}}),
                )
                .await;
                while let Ok(Some(Ok(Message::Text(text)))) =
                    tokio::time::timeout(Duration::from_secs(3), ws.next()).await
                {
                    let request: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                    let method = request["method"].as_str().unwrap_or("");
                    let Some((_, payload)) = responses.iter().find(|(name, _)| *name == method)
                    else {
                        send_json(
                            &mut ws,
                            json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601,"message":"method not found"}}),
                        )
                        .await;
                        continue;
                    };
                    let mut value = payload.clone();
                    value["gateway"] = json!(marker);
                    send_json(
                        &mut ws,
                        json!({"jsonrpc":"2.0","id":request["id"],"result":value}),
                    )
                    .await;
                }
            });
            format!("ws://{addr}")
        }

        let ws_billing = spawn_mock(
            "billing-a",
            vec![
                (
                    "usage.summary",
                    json!({"total_tokens": 1234, "cost_usd": 1.5, "session_token": "billing-secret-token"}),
                ),
                (
                    "billing.status",
                    json!({"plan": "plus", "api_key": "billing-secret-key"}),
                ),
            ],
        )
        .await;
        let ws_system = spawn_mock(
            "system-b",
            vec![
                (
                    "runtime.describe",
                    json!({"version": "0.2.0", "secret": "system-secret-token"}),
                ),
                (
                    "logs.list",
                    json!({"entries": [{"message": "gateway ready"}], "authorization": "system-secret-auth"}),
                ),
            ],
        )
        .await;

        let connection_a = hermes_protocol::GatewayClient::connect(
            hermes_protocol::resolve_remote(&ws_billing, None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
        let connection_b = hermes_protocol::GatewayClient::connect(
            hermes_protocol::resolve_remote(&ws_system, None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
        let client_a = connection_a.client.clone();
        let client_b = connection_b.client.clone();
        let (billing, system) = tokio::task::spawn_blocking(move || {
            let billing = collect_operation_requests(
                &client_a,
                &[
                    (OperationalModule::UsageBilling, "usage.summary"),
                    (OperationalModule::UsageBilling, "billing.status"),
                    (OperationalModule::UsageBilling, "subscription.status"),
                ],
            )
            .unwrap();
            let system = collect_operation_requests(
                &client_b,
                &[
                    (OperationalModule::Capabilities, "runtime.describe"),
                    (OperationalModule::Logs, "logs.list"),
                    (OperationalModule::Starmap, "starmap.get"),
                ],
            )
            .unwrap();
            (billing, system)
        })
        .await
        .unwrap();
        assert_eq!(billing["usage.summary"]["gateway"], "billing-a");
        assert_eq!(billing["usage.summary"]["total_tokens"], 1234);
        assert_eq!(billing["usage.summary"]["session_token"], "••••");
        assert_eq!(billing["billing.status"]["api_key"], "••••");
        assert!(!billing.to_string().contains("billing-secret"));
        // Missing optional method was tolerated and did not block other methods.
        assert!(billing.get("subscription.status").is_none());

        assert_eq!(system["runtime.describe"]["gateway"], "system-b");
        assert_eq!(system["runtime.describe"]["secret"], "••••");
        assert_eq!(system["logs.list"]["authorization"], "••••");
        assert!(!system.to_string().contains("system-secret"));
        assert!(system.get("starmap.get").is_none());
        connection_a.join();
        connection_b.join();
    }
    #[test]
    fn diagram_viewer_context_menu_and_right_sidebar_tab_lifecycle() {
        let mut state = State::demo_scene("empty");
        let source = "flowchart TD\nA[Start] --> B[End]";
        state.open_diagram_context_menu(source, "entry-0-b0-mermaid-diagram");
        assert_eq!(
            state.image_context_menu.as_ref().map(|menu| menu.diagram),
            Some(true)
        );
        assert!(state.show_context_image_in_sidebar());
        assert!(state.right_sidebar_open());
        assert_eq!(state.right_sidebar_tabs().len(), 2);
        assert_eq!(state.right_sidebar_active(), 1);
        assert!(matches!(
            &state.right_sidebar_tabs()[1],
            RightSidebarTab::Diagram { source: open, .. } if open == source
        ));
        // Adding the same diagram focuses the existing tab instead of duplicating it.
        state.open_diagram_context_menu(source, "entry-0-b0-mermaid-diagram");
        assert!(state.show_context_image_in_sidebar());
        assert_eq!(state.right_sidebar_tabs().len(), 2);

        state.open_diagram_viewer(source, "entry-0-b0-mermaid-diagram");
        assert!(state.diagram_viewer.is_some());
        assert!(state.image_viewer.is_none());
        state.open_image_viewer("/tmp/a.png", "image-anchor");
        assert!(state.image_viewer.is_some());
        assert!(state.diagram_viewer.is_none());
        state.open_diagram_viewer(source, "entry-0-b0-mermaid-diagram");
        assert!(state.diagram_viewer.is_some());
        assert!(state.image_viewer.is_none());
        state.close_diagram_viewer();
        assert!(state.diagram_viewer.is_none());

        assert!(state.close_right_sidebar_tab(1));
        assert_eq!(state.right_sidebar_tabs().len(), 1);
        assert!(matches!(
            state.right_sidebar_tabs()[0],
            RightSidebarTab::Agent
        ));
    }
    #[test]
    fn chat_width_setting_persists_only_safe_preference_and_applies() {
        let mut state = State::demo_scene("empty");
        assert_eq!(state.chat_width, ChatWidth::Standard);
        state.set_chat_width(ChatWidth::Wide);
        assert_eq!(state.chat_width, ChatWidth::Wide);
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Chat panel width: Wide")
        );
        let prefs = state.build_preferences(false);
        assert_eq!(prefs.chat_width, ChatWidth::Wide);
        let json = serde_json::to_string(&prefs).unwrap();
        assert!(json.contains("\"chat_width\":\"wide\""));
        state.apply_preferences(crate::preferences::Preferences {
            chat_width: ChatWidth::Full,
            ..crate::preferences::Preferences::default()
        });
        assert_eq!(state.chat_width, ChatWidth::Full);
        state.set_chat_width(ChatWidth::Standard);
        assert_eq!(
            state.build_preferences(false).chat_width,
            ChatWidth::Standard
        );
    }

    #[test]
    fn pinned_sessions_order_persist_per_profile_and_ignore_stale_ids() {
        let mut state = State::demo_scene("empty");
        state.sessions = ["s-a", "s-b", "s-c"]
            .into_iter()
            .map(|id| SessionRow {
                id: id.to_owned(),
                title: id.to_owned(),
                ..SessionRow::default()
            })
            .collect();
        let ids = |s: &State| -> Vec<String> {
            s.visible_sessions()
                .into_iter()
                .map(|row| row.id.clone())
                .collect()
        };
        assert_eq!(ids(&state), ["s-a", "s-b", "s-c"]);
        state.set_session_pinned("s-c", true);
        state.set_session_pinned("s-a", true);
        assert_eq!(ids(&state), ["s-c", "s-a", "s-b"]);
        // Re-pinning an already pinned row is a no-op (no duplicates).
        state.set_session_pinned("s-c", true);
        assert_eq!(ids(&state), ["s-c", "s-a", "s-b"]);
        let prefs = state.build_preferences_for_tests();
        assert_eq!(prefs.pinned_sessions["default"], ["s-c", "s-a"]);

        // Restoring preferences per profile keeps the ordering; stale ids are ignored.
        let mut restored = State::demo_scene("empty");
        let mut pinned = prefs.pinned_sessions.clone();
        pinned
            .get_mut("default")
            .unwrap()
            .push("missing-session".to_owned());
        pinned.insert("beta".to_owned(), vec!["s-b".to_owned()]);
        restored.apply_preferences(crate::preferences::Preferences {
            pinned_sessions: pinned,
            ..Default::default()
        });
        restored.sessions = state.sessions.clone();
        assert_eq!(ids(&restored), ["s-c", "s-a", "s-b"]);
        restored.profile = "beta".to_owned();
        assert_eq!(ids(&restored), ["s-b", "s-a", "s-c"]);
        restored.profile = "default".to_owned();
        // Active search results obey the same pinned-first order.
        restored.session_search = TextEdit::new("s-");
        assert_eq!(ids(&restored), ["s-c", "s-a", "s-b"]);
        restored.session_search.clear();
        restored.set_session_pinned("s-c", false);
        assert_eq!(ids(&restored), ["s-a", "s-b", "s-c"]);
        assert!(!restored.is_session_pinned("s-c"));

        // Archiving/deleting a pinned session removes its pin.
        restored.selected = Some("s-a".to_owned());
        restored.archive_current();
        assert!(!restored.is_session_pinned("s-a"));
        assert_eq!(ids(&restored), ["s-b", "s-c"]);
        let mut local = State::demo_scene("empty");
        local.sessions = state.sessions.clone();
        local.set_session_pinned("s-b", true);
        local.selected = Some("s-b".to_owned());
        local.confirm_delete = Some("s-b".to_owned());
        local.confirm_delete_session();
        assert!(!local.is_session_pinned("s-b"));
        assert_eq!(ids(&local), ["s-a", "s-c"]);
    }

    #[test]
    fn archive_view_separates_archived_sessions_and_restores_with_confirmation() {
        let mut state = State::demo_scene("empty");
        assert!(state.sessions.iter().all(|row| row.id != "demo-old"));
        assert!(
            state
                .archived_sessions
                .iter()
                .any(|row| row.id == "demo-old")
        );
        assert!(!state.session_archive_view);
        let active_ids = |s: &State| -> Vec<String> {
            s.visible_sessions()
                .into_iter()
                .map(|row| row.id.clone())
                .collect()
        };
        assert!(!active_ids(&state).iter().any(|id| id == "demo-old"));

        state.toggle_session_archive_view();
        assert!(state.session_archive_view);
        assert!(state.archived_sessions.iter().all(|row| row.archived));
        // Active search state never mixes with the archive list.
        state.session_search = TextEdit::new("Archiving");
        assert!(!active_ids(&state).iter().any(|id| id == "demo-old"));
        state.session_search.clear();

        state.request_restore_archived("missing-session");
        assert!(state.confirm_restore_session.is_none());
        assert!(
            state
                .archived_sessions_error
                .as_deref()
                .unwrap_or("")
                .contains("no longer available")
        );
        state.request_restore_archived("demo-old");
        assert_eq!(state.confirm_restore_session.as_deref(), Some("demo-old"));
        state.cancel_restore_archived();
        assert!(state.confirm_restore_session.is_none());

        // A gateway failure keeps the archived row and surfaces a readable error.
        state.confirm_restore_session = Some("demo-old".to_owned());
        state.apply_archived_restore_outcome(
            "demo-old",
            Err(ProtocolError::Rejected("gateway refused".to_owned())),
        );
        assert!(
            state
                .archived_sessions
                .iter()
                .any(|row| row.id == "demo-old")
        );
        assert!(state.sessions.iter().all(|row| row.id != "demo-old"));
        assert!(
            state
                .archived_sessions_error
                .as_deref()
                .unwrap_or("")
                .contains("gateway refused")
        );

        // Confirmed restore moves the row back to active chats and leaves the archive view.
        state.request_restore_archived("demo-old");
        state.confirm_restore_archived();
        assert!(
            state
                .archived_sessions
                .iter()
                .all(|row| row.id != "demo-old")
        );
        let restored = state
            .sessions
            .iter()
            .find(|row| row.id == "demo-old")
            .expect("restored row");
        assert!(!restored.archived);
        assert_eq!(state.note.as_deref(), Some("Session restored to chats."));
        state.toggle_session_archive_view();
        assert!(!state.session_archive_view);
        assert_eq!(state.visible_sessions()[0].id, "demo-old");

        // Archiving an active chat adds it to the archive list immediately.
        state.selected = Some("demo-rust".to_owned());
        state.archive_current();
        assert!(
            state
                .archived_sessions
                .iter()
                .any(|row| row.id == "demo-rust")
        );
        assert!(state.sessions.iter().all(|row| row.id != "demo-rust"));
        assert!(!state.session_archive_view);
    }

    #[derive(Debug, Clone)]
    struct MockOAuthRequest {
        method: String,
        path: String,
        headers: HashMap<String, String>,
        body: String,
    }

    struct MockOAuthResponse {
        status: u16,
        body: String,
        headers: Vec<(String, String)>,
    }

    impl MockOAuthResponse {
        fn json(status: u16, body: &str) -> Self {
            Self {
                status,
                body: body.to_owned(),
                headers: Vec::new(),
            }
        }

        fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_owned(), value.to_owned()));
            self
        }
    }

    fn spawn_oauth_mock(
        expected_requests: usize,
        handler: impl Fn(&MockOAuthRequest) -> MockOAuthResponse + Send + Sync + 'static,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<MockOAuthRequest>>>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind oauth mock");
        let addr = listener.local_addr().expect("oauth mock addr");
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let handler = Arc::new(handler);
        let handle = std::thread::spawn(move || {
            for _ in 0..expected_requests {
                let (stream, _) = listener.accept().expect("accept oauth request");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("mock timeout");
                let mut reader = BufReader::new(stream.try_clone().expect("clone mock stream"));
                let mut line = String::new();
                reader.read_line(&mut line).expect("request line");
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                let mut headers = HashMap::new();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).expect("header line");
                    if header == "\r\n" || header.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':') {
                        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                    }
                }
                let length: usize = headers
                    .get("content-length")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                if length > 0 {
                    reader.read_exact(&mut body).expect("request body");
                }
                let request = MockOAuthRequest {
                    method,
                    path,
                    headers,
                    body: String::from_utf8_lossy(&body).into_owned(),
                };
                recorded
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(request.clone());
                let response = handler(&request);
                let reason = match response.status {
                    200 => "OK",
                    302 => "Found",
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    500 => "Internal Server Error",
                    _ => "Error",
                };
                let mut head = format!(
                    "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    response.status,
                    reason,
                    response.body.len()
                );
                for (name, value) in &response.headers {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str("\r\n");
                let mut stream = stream;
                stream.write_all(head.as_bytes()).expect("response head");
                stream
                    .write_all(response.body.as_bytes())
                    .expect("response body");
            }
        });
        (format!("http://{addr}"), requests, handle)
    }

    fn query_value(path: &str, key: &str) -> Option<String> {
        let query = path.split_once('?')?.1;
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if name == key {
                let mut out = String::new();
                let bytes = value.as_bytes();
                let mut index = 0;
                while index < bytes.len() {
                    if bytes[index] == b'%' && index + 2 < bytes.len() {
                        let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
                        if let Ok(byte) = u8::from_str_radix(hex, 16) {
                            out.push(byte as char);
                            index += 3;
                            continue;
                        }
                    }
                    out.push(bytes[index] as char);
                    index += 1;
                }
                return Some(out);
            }
        }
        None
    }

    fn hit_oauth_loopback(redirect_uri: &str, state: &str, code: &str) {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let url = redirect_uri
            .strip_prefix("http://")
            .expect("loopback http url");
        let (host_port, _path) = url.split_once('/').unwrap_or((url, ""));
        let mut stream = TcpStream::connect(host_port).expect("connect loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("loopback timeout");
        let mut encoded_state = String::new();
        for byte in state.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
                encoded_state.push(byte as char);
            } else {
                encoded_state.push_str(&format!("%{byte:02X}"));
            }
        }
        write!(
            stream,
            "GET /callback?code={code}&state={encoded_state} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
        )
        .expect("write callback");
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
    }

    fn oauth_headless_state(base_url: &str, headers: &[(&str, &str)]) -> State {
        let mut state = State::demo_scene("signin-oauth");
        let form = state.sign_in.as_mut().expect("oauth form");
        form.url = format!("{base_url}/hermes");
        form.display_host = "mock-gateway".to_owned();
        form.headers = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        state
    }

    fn oauth_headless_runtime(state: State) -> (rune::Runtime<State>, rune::AppHandle<State>) {
        let spec = rune::AppSpec::<State>::new(
            "Hermes Rune OAuth Test",
            (1240.0, 800.0),
            || unreachable!("init supplies state"),
            crate::view::view,
        );
        let app = rune::App::new(spec);
        let handle = app.handle();
        let mut state = state;
        state.handle = Some(handle.clone());
        let app = app.init(move || state);
        let rt = app.headless_runtime(
            (1240.0, 800.0),
            rune::Env {
                scale: 1.0,
                system_dark: true,
            },
        );
        (rt, handle)
    }

    fn wait_oauth_state(
        rt: &mut rune::Runtime<State>,
        timeout: Duration,
        condition: impl Fn(&State) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            rt.frame(1.0 / 60.0);
            if condition(&rt.state) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn oauth_worker_with_app_handle_sends_headers_through_external_redirect_token_refresh_and_ticket()
     {
        let _serial = TEST_OAUTH_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        use std::sync::Mutex;

        let loopback = Arc::new(Mutex::new(None::<(String, String)>));
        let capture = loopback.clone();
        let (base, requests, server) = spawn_oauth_mock(4, move |request| {
            assert_eq!(
                request
                    .headers
                    .get("cf-access-client-id")
                    .map(String::as_str),
                Some("cf-id"),
                "missing header on {} {}",
                request.method,
                request.path
            );
            assert_eq!(
                request
                    .headers
                    .get("cf-access-client-secret")
                    .map(String::as_str),
                Some("cf-secret")
            );
            match (request.method.as_str(), request.path.as_str()) {
                ("GET", path) if path.starts_with("/hermes/auth/native/authorize?") => {
                    let redirect = query_value(path, "redirect_uri").expect("redirect_uri");
                    let state = query_value(path, "state").expect("state");
                    *capture.lock().unwrap() = Some((redirect.clone(), state.clone()));
                    MockOAuthResponse::json(302, "").header(
                        "Location",
                        &format!(
                            "https://idp.example/oauth/authorize?client_id=hermes&state={state}"
                        ),
                    )
                }
                ("POST", "/hermes/auth/native/token") => {
                    let body: Value = serde_json::from_str(&request.body).expect("token body");
                    assert_eq!(body["code"], "code-e2e");
                    MockOAuthResponse::json(
                        200,
                        r#"{"access_token":"access-old","refresh_token":"refresh-old","expires_at":1.0,"provider":"nous","user_id":"u-1"}"#,
                    )
                }
                ("POST", "/hermes/auth/native/refresh") => {
                    let body: Value = serde_json::from_str(&request.body).expect("refresh body");
                    assert_eq!(body["refresh_token"], "refresh-old");
                    MockOAuthResponse::json(
                        200,
                        r#"{"access_token":"access-new","refresh_token":"refresh-new","expires_at":9999999999,"provider":"nous","user_id":"u-1"}"#,
                    )
                }
                ("POST", "/hermes/api/auth/ws-ticket") => {
                    assert_eq!(
                        request.headers.get("authorization").map(String::as_str),
                        Some("Bearer access-new")
                    );
                    MockOAuthResponse::json(200, r#"{"ticket":"ticket-e2e","ttl_seconds":30}"#)
                }
                other => panic!("unexpected oauth request {other:?}"),
            }
        });
        TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        let state = oauth_headless_state(
            &base,
            &[
                ("CF-Access-Client-Id", "cf-id"),
                ("CF-Access-Client-Secret", "cf-secret"),
            ],
        );
        let (mut rt, handle) = oauth_headless_runtime(state);
        rt.frame(0.0);
        handle.update(|s, tx| {
            s.begin_oauth_sign_in();
            tx.instant();
        });
        assert!(
            wait_oauth_state(&mut rt, Duration::from_secs(3), |s| {
                s.sign_in
                    .as_ref()
                    .and_then(|form| form.oauth_url.as_deref())
                    .is_some_and(|url| url.starts_with("https://idp.example/oauth/authorize"))
            }),
            "worker did not publish external redirect: {:?}",
            rt.state.sign_in.as_ref().map(|f| (&f.oauth_url, &f.error))
        );
        let external = rt
            .state
            .sign_in
            .as_ref()
            .and_then(|form| form.oauth_url.clone())
            .expect("external oauth url");
        let opened = TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(opened, vec![external.clone()]);
        assert!(rt.state.sign_in.as_ref().unwrap().error.is_none());

        let (redirect, oauth_state) = loopback
            .lock()
            .unwrap()
            .clone()
            .expect("authorize query captured");
        hit_oauth_loopback(&redirect, &oauth_state, "code-e2e");
        assert!(
            wait_oauth_state(&mut rt, Duration::from_secs(5), |s| s.sign_in.is_none()),
            "worker did not finish sign-in: error={:?} note={:?}",
            rt.state.error,
            rt.state.note
        );
        assert!(rt.state.error.is_none(), "{:?}", rt.state.error);
        assert!(
            rt.state
                .connections
                .remote_session(&rt.state.profile)
                .is_some(),
            "signed-in session must be retained in memory"
        );
        server.join().expect("mock server");
        assert_eq!(requests.lock().unwrap().len(), 4);
    }

    #[test]
    fn oauth_worker_with_app_handle_surfaces_browser_limitation_and_can_cancel() {
        let _serial = TEST_OAUTH_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (base, _requests, server) = spawn_oauth_mock(2, |request| {
            if request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str)
                == Some("cf-id")
            {
                MockOAuthResponse::json(200, "<html>gateway consent</html>")
            } else {
                MockOAuthResponse::json(403, "<html>header required</html>")
            }
        });
        TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        let state = oauth_headless_state(&base, &[("CF-Access-Client-Id", "cf-id")]);
        let (mut rt, handle) = oauth_headless_runtime(state);
        rt.frame(0.0);
        handle.update(|s, tx| {
            s.begin_oauth_sign_in();
            tx.instant();
        });
        assert!(
            wait_oauth_state(&mut rt, Duration::from_secs(3), |s| {
                s.sign_in
                    .as_ref()
                    .and_then(|form| form.error.as_deref())
                    .is_some_and(|error| {
                        error.contains("browsers cannot attach custom connection headers")
                    })
            }),
            "missing limitation message: {:?}",
            rt.state.sign_in.as_ref().map(|f| (&f.oauth_url, &f.error))
        );
        let form = rt.state.sign_in.as_ref().unwrap();
        assert!(
            form.oauth_url
                .as_deref()
                .is_some_and(|url| url.starts_with(&format!("{base}/hermes/auth/native/authorize")))
        );
        let opened = TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(opened, vec![form.oauth_url.clone().unwrap()]);
        server.join().expect("mock server");
        handle.update(|s, tx| {
            s.cancel_oauth_sign_in();
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.note.as_deref(), Some("Sign-in cancelled."));
        assert!(
            rt.state
                .sign_in
                .as_ref()
                .is_some_and(|form| !form.submitting)
        );
    }

    #[test]
    fn oauth_worker_cancels_slow_preflight_without_opening_browser() {
        let _serial = TEST_OAUTH_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (base, _requests, server) = spawn_oauth_mock(1, |_request| {
            std::thread::sleep(Duration::from_millis(600));
            MockOAuthResponse::json(302, "")
                .header("Location", "https://idp.example/oauth/authorize?state=slow")
        });
        TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        let state = oauth_headless_state(&base, &[("CF-Access-Client-Id", "cf-id")]);
        let (mut rt, handle) = oauth_headless_runtime(state);
        rt.frame(0.0);
        handle.update(|s, tx| {
            s.begin_oauth_sign_in();
            tx.instant();
        });
        assert!(wait_oauth_state(&mut rt, Duration::from_secs(2), |s| {
            s.sign_in.as_ref().is_some_and(|form| form.submitting)
        }));
        std::thread::sleep(Duration::from_millis(40));
        handle.update(|s, tx| {
            s.cancel_oauth_sign_in();
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.note.as_deref(), Some("Sign-in cancelled."));
        assert!(
            rt.state
                .sign_in
                .as_ref()
                .is_some_and(|form| !form.submitting)
        );
        // Wait past the mock server's delay; the cancelled preflight must not open a browser.
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        while std::time::Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            TEST_OPENED_SIGN_IN_URLS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
        );
        assert!(
            rt.state
                .sign_in
                .as_ref()
                .is_some_and(|form| form.oauth_url.is_none())
        );
        server.join().expect("mock server");
    }

    #[test]
    fn branch_from_message_requires_durable_row_confirms_and_handles_results() {
        let mut state = State::demo_scene("empty");
        state.selected = Some("demo-rust".to_owned());
        state.timeline.load_history(&[
            serde_json::from_value(json!({"role": "user", "text": "first question", "row_id": 10}))
                .unwrap(),
            serde_json::from_value(
                json!({"role": "assistant", "text": "first reply", "row_id": 11}),
            )
            .unwrap(),
        ]);
        // Idle + empty composer branches immediately in demo.
        state.request_branch_from_message(0);
        assert!(state.pending_branch_message.is_none());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("branch created locally from this message")
        );

        // Busy turn requires confirmation instead of branching immediately.
        state.busy = true;
        state.request_branch_from_message(1);
        let pending = state
            .pending_branch_message
            .clone()
            .expect("pending branch");
        assert_eq!(pending.row_id, 11);
        assert_eq!(pending.label, "assistant reply");
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Confirm branching")
        );
        state.confirm_branch_from_message();
        assert!(state.pending_branch_message.is_none());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("branch created locally from this message")
        );
        state.busy = false;

        // Unsaved composer text also needs confirmation; Cancel leaves the transcript unchanged.
        state.draft = TextEdit::new("unsaved draft");
        state.request_branch_from_message(0);
        assert!(state.pending_branch_message.is_some());
        state.cancel_branch_from_message();
        assert!(state.pending_branch_message.is_none());
        state.draft.clear();
        assert_eq!(state.timeline.entries().len(), 2);

        // An optimistic message without a durable row id explains why it cannot be branched.
        state.timeline.add_user_message("optimistic prompt", None);
        let optimistic = state.timeline.entries().len() - 1;
        state.request_branch_from_message(optimistic);
        assert!(state.pending_branch_message.is_none());
        assert!(
            state
                .error
                .as_deref()
                .unwrap_or("")
                .contains("no durable row id")
        );

        // A successful branch receipt adds the child row, switches to it, and keeps the original.
        state.error = None;
        state.selected = Some("demo-rust".to_owned());
        state.sessions = demo_sessions();
        let receipt: ModelMutationReceipt = serde_json::from_value(json!({
            "branched_session_id": "branch-1",
            "title": "Branch One",
            "copied_messages": 1
        }))
        .unwrap();
        state.complete_branch_from_message("demo-rust", Ok(receipt));
        assert_eq!(state.selected.as_deref(), Some("branch-1"));
        assert_eq!(state.title, "Branch One");
        assert!(state.sessions.iter().any(|row| row.id == "branch-1"));
        assert!(state.sessions.iter().any(|row| row.id == "demo-rust"));
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Branch created: branch-1")
        );

        // A gateway refusal leaves the original selection active and shows the error.
        let mut failed = State::demo_scene("empty");
        failed.selected = Some("demo-rust".to_owned());
        failed.complete_branch_from_message(
            "demo-rust",
            Err(ProtocolError::Rejected("session_busy".to_owned())),
        );
        assert_eq!(failed.selected.as_deref(), Some("demo-rust"));
        assert!(
            failed
                .error
                .as_deref()
                .unwrap_or("")
                .contains("Could not branch from this message")
        );

        // Older gateways rejecting through_message_id get an explicit unsupported message.
        failed.complete_branch_from_message(
            "demo-rust",
            Err(ProtocolError::rpc(
                -32602,
                "Invalid params",
                Some(json!({"reason": "invalid_params", "field": "through_message_id"})),
            )),
        );
        assert!(
            failed
                .error
                .as_deref()
                .unwrap_or("")
                .contains("does not support branching from a message"),
            "unexpected error: {:?}",
            failed.error
        );

        // Pending confirmation clears on new chat / session switches.
        state.busy = true;
        state.request_branch_from_message(0);
        assert!(state.pending_branch_message.is_some());
        state.new_chat();
        assert!(state.pending_branch_message.is_none());
    }

    #[test]
    fn structured_server_request_cards_and_clarify_mapping_answer_by_contract() {
        let mut state = State::demo_scene("empty");
        state.selected = Some("demo-rust".to_owned());
        state.runtime_session = Some("rt-1".to_owned());

        // theme.pick renders structured accent options and shapes ThemePickResult answers.
        state.pending_server_request = Some(PendingServerRequest::new(
            json!("theme-1"),
            "theme.pick".to_owned(),
            &json!({"session_id": "rt-1", "picker": "accent"}),
        ));
        let theme_card = state
            .pending_server_request
            .as_ref()
            .expect("theme card")
            .card
            .clone();
        assert_eq!(theme_card.title, "PICK ACCENT");
        assert!(theme_card.options.iter().any(|option| option.id == "nous"));
        assert_eq!(
            theme_card.answer("", Some("nous"), false),
            json!({"picked": {"accent": "nous"}})
        );
        state.select_server_request_option("nous");
        assert_eq!(state.server_request_choice.as_deref(), Some("nous"));
        state.submit_server_request();
        assert!(state.pending_server_request.is_none());
        assert!(state.server_request_choice.is_none());
        assert!(
            state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Demo: answered server request `theme.pick`")
        );

        // setup_beat card.options accepts the picked id and shapes SetupBeatResult.
        state.pending_server_request = Some(PendingServerRequest::new(
            json!("setup-1"),
            "setup_beat".to_owned(),
            &json!({
                "session_id": "rt-1",
                "beat": "layout",
                "question": "Pick a layout",
                "card": {"options": [{"id": "split", "label": "Split"}, {"id": "deck", "label": "Deck"}]}
            }),
        ));
        let setup_card = state
            .pending_server_request
            .as_ref()
            .expect("setup card")
            .card
            .clone();
        assert_eq!(setup_card.options.len(), 2);
        assert_eq!(
            setup_card.answer("", Some("split"), false),
            json!({"answer": {"layout": "split"}})
        );
        state.select_server_request_option("split");
        state.submit_server_request();
        assert!(state.pending_server_request.is_none());

        // Legacy server→client clarify maps to the existing question card.
        state.handle_notice(Notice::ServerRequest {
            id: json!("clarify-1"),
            method: "clarify".to_owned(),
            params: json!({
                "session_id": "rt-1",
                "questions": [{
                    "qid": "q1",
                    "question": "Which environment?",
                    "choices": ["staging", "prod"]
                }]
            }),
        });
        {
            let clarify = state.pending_clarify.as_ref().expect("clarify card");
            assert!(matches!(
                &clarify.reply,
                ClarifyReply::ServerRequest { id } if id == &json!("clarify-1")
            ));
            assert_eq!(clarify.questions.len(), 1);
        }
        state.clarify_select_choice("q1", "prod");
        state.submit_clarify();
        assert!(state.pending_clarify.is_none());
        assert!(
            state
                .timeline
                .entries()
                .iter()
                .any(|entry| entry.text.contains("Clarify: Which environment? — prod"))
        );
    }

    #[test]
    fn pinned_session_order_can_move_up_down_and_persist() {
        let mut state = State::demo_scene("empty");
        state.sessions = ["s-a", "s-b", "s-c"]
            .into_iter()
            .map(|id| SessionRow {
                id: id.to_owned(),
                title: id.to_owned(),
                ..SessionRow::default()
            })
            .collect();
        state.set_session_pinned("s-a", true);
        state.set_session_pinned("s-b", true);
        state.set_session_pinned("s-c", true);
        let ids = |s: &State| -> Vec<String> {
            s.visible_sessions()
                .into_iter()
                .map(|row| row.id.clone())
                .collect()
        };
        assert_eq!(ids(&state), ["s-a", "s-b", "s-c"]);
        state.move_pinned_session("s-c", -1);
        assert_eq!(ids(&state), ["s-a", "s-c", "s-b"]);
        assert_eq!(
            state.build_preferences_for_tests().pinned_sessions["default"],
            ["s-a", "s-c", "s-b"]
        );
        state.move_pinned_session("s-a", 1);
        assert_eq!(ids(&state), ["s-c", "s-a", "s-b"]);
        // Edge moves are no-ops; stale ids do nothing.
        state.move_pinned_session("s-c", -1);
        state.move_pinned_session("s-b", 1);
        state.move_pinned_session("missing", 1);
        assert_eq!(ids(&state), ["s-c", "s-a", "s-b"]);
        assert_eq!(state.note.as_deref(), Some("Pin order updated."));
    }

    #[test]
    fn oauth_browser_launch_failure_keeps_copyable_link_and_readable_message() {
        let _serial = TEST_OAUTH_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (base, _requests, server) = spawn_oauth_mock(1, |request| {
            assert_eq!(
                request
                    .headers
                    .get("cf-access-client-id")
                    .map(String::as_str),
                Some("cf-id")
            );
            MockOAuthResponse::json(200, "<html>gateway consent</html>")
        });
        TEST_OPENED_SIGN_IN_URLS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        *TEST_SIGN_IN_BROWSER_ERROR
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some("xdg-open is not installed".to_owned());
        let state = oauth_headless_state(&base, &[("CF-Access-Client-Id", "cf-id")]);
        let (mut rt, handle) = oauth_headless_runtime(state);
        rt.frame(0.0);
        handle.update(|s, tx| {
            s.begin_oauth_sign_in();
            tx.instant();
        });
        assert!(
            wait_oauth_state(&mut rt, Duration::from_secs(3), |s| {
                s.note
                    .as_deref()
                    .is_some_and(|note| note.contains("Could not open a browser automatically"))
            }),
            "missing browser failure note: {:?}",
            rt.state.note
        );
        let note = rt.state.note.clone().unwrap_or_default();
        assert!(note.contains("xdg-open is not installed"), "{note}");
        assert!(note.contains("Use the sign-in link below"), "{note}");
        let url = rt
            .state
            .sign_in
            .as_ref()
            .and_then(|form| form.oauth_url.clone())
            .expect("sign-in link remains available");
        assert!(url.starts_with(&format!("{base}/hermes/auth/native/authorize")));
        handle.update(|s, tx| {
            s.cancel_oauth_sign_in();
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        *TEST_SIGN_IN_BROWSER_ERROR
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        server.join().expect("mock server");
    }

    fn state_headless_runtime(mut state: State) -> (rune::Runtime<State>, rune::AppHandle<State>) {
        let spec = rune::AppSpec::<State>::new(
            "Hermes Rune State Test",
            (1240.0, 800.0),
            || unreachable!("init supplies state"),
            crate::view::view,
        );
        let app = rune::App::new(spec);
        let handle = app.handle();
        state.handle = Some(handle.clone());
        state.start_routed_notice_bridge();
        let app = app.init(move || state);
        let rt = app.headless_runtime(
            (1240.0, 800.0),
            rune::Env {
                scale: 1.0,
                system_dark: true,
            },
        );
        (rt, handle)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn state_owns_active_reconnect_and_registry_supervision_stays_disabled() {
        use futures_util::{SinkExt, StreamExt};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;
        use tokio_tungstenite::tungstenite::Message;

        async fn handshake(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
            ws.send(Message::Text(
                json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready","payload":{}}})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            loop {
                let Some(Ok(message)) = ws.next().await else {
                    panic!("socket ended during handshake");
                };
                if let Message::Text(text) = message {
                    let value: Value = serde_json::from_str(text.as_str()).unwrap();
                    if value["method"] == "client.capabilities" {
                        ws.send(Message::Text(
                            json!({"jsonrpc":"2.0","id":value["id"],"result":{"server_requests":[]}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        return;
                    }
                }
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_server = accepts.clone();
        let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
        // The listener also receives plain HTTP REST calls (for example the session list).
        // Classify connections by their headers, answer plain HTTP with 404 and only hand
        // WebSocket upgrades to the gateway script below.
        let accept_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(accepted) => accepted,
                    Err(_) => return,
                };
                let mut header = Vec::new();
                loop {
                    let mut peeked = [0u8; 1024];
                    let Ok(read) = stream.peek(&mut peeked).await else {
                        break;
                    };
                    if read == 0 {
                        break;
                    }
                    header = peeked[..read].to_vec();
                    if header.windows(4).any(|window| window == b"\r\n\r\n")
                        || header.len() >= peeked.len()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let lower = String::from_utf8_lossy(&header).to_ascii_lowercase();
                let is_websocket = lower.contains("upgrade:")
                    && lower.contains("websocket")
                    && lower.contains("sec-websocket-key");
                if !is_websocket {
                    let mut drain = [0u8; 4096];
                    let _ = stream.read(&mut drain).await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .await;
                    let _ = stream.shutdown().await;
                    continue;
                }
                accepts_server.fetch_add(1, Ordering::SeqCst);
                if ws_tx.send(stream).is_err() {
                    return;
                }
            }
        });
        let (crash_tx, crash_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let first = ws_rx.recv().await.unwrap();
            let mut ws = accept_async(first).await.unwrap();
            handshake(&mut ws).await;
            // Absorb initial RPCs until the test simulates a gateway crash.
            tokio::select! {
                _ = crash_rx => {}
                _ = async {
                    while let Some(message) = ws.next().await {
                        match message {
                            Ok(Message::Text(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {}
                            _ => break,
                        }
                    }
                } => {}
            }
            drop(ws);

            // A second WebSocket is the State-owned reconnect. Any extra WebSocket accept would
            // be a hidden competing supervisor dial and fails the accept-count assertions.
            let second = ws_rx.recv().await.unwrap();
            let mut ws = accept_async(second).await.unwrap();
            handshake(&mut ws).await;
            while let Some(message) = ws.next().await {
                match message {
                    Ok(Message::Text(_)) | Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {}
                    _ => break,
                }
            }
        });

        let endpoint = Endpoint::Remote {
            url: format!("ws://{addr}"),
            token: Some("integration-token".to_owned()),
            headers: BTreeMap::new(),
        };
        let (mut rt, handle) = state_headless_runtime(State::new(endpoint, None));
        rt.frame(0.0);
        handle.update(|s, tx| {
            s.start_connect();
            tx.instant();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        loop {
            rt.frame(1.0 / 60.0);
            if rt.state.phase == Phase::Ready && rt.state.connection_key.is_some() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "initial connect did not become ready: phase={:?} error={:?} note={:?}",
                rt.state.phase,
                rt.state.error,
                rt.state.note
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let key = rt.state.connection_key.clone().unwrap();
        let first_instance = rt.state.connection_instance.unwrap();
        assert!(
            !rt.state
                .connections
                .supervision(&key)
                .expect("active entry policy")
                .auto_reconnect,
            "the active entry must opt out of registry supervision"
        );
        assert_eq!(accepts.load(Ordering::SeqCst), 1);

        // Drop the gateway socket: State receives the routed Closed notice, removes the dead
        // registry entry and owns the backoff timer.
        crash_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            rt.frame(1.0 / 60.0);
            if rt.state.connection_key.is_none() && rt.state.reconnect_attempt == 1 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "State did not schedule its reconnect: phase={:?} key={:?} attempt={}",
                rt.state.phase,
                rt.state.connection_key,
                rt.state.reconnect_attempt
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.phase, Phase::Connecting);
        assert!(rt.state.connections.is_empty());
        assert!(
            rt.state
                .note
                .as_deref()
                .unwrap_or("")
                .contains("Retrying in")
        );

        // While State waits out its own initial backoff, the registry must not dial a hidden
        // replacement in the background.
        let quiet_until = std::time::Instant::now() + Duration::from_millis(150);
        while std::time::Instant::now() < quiet_until {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            1,
            "disabled registry supervision dialled during State backoff"
        );

        // State's timer fires, reconnects once with a fresh instance and keeps registry
        // supervision disabled on the replacement entry.
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        loop {
            rt.frame(1.0 / 60.0);
            if rt.state.phase == Phase::Ready
                && rt
                    .state
                    .connection_instance
                    .is_some_and(|instance| instance != first_instance)
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "State did not reconnect: phase={:?} error={:?} note={:?}",
                rt.state.phase,
                rt.state.error,
                rt.state.note
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let new_key = rt.state.connection_key.clone().unwrap();
        assert!(
            !rt.state
                .connections
                .supervision(&new_key)
                .expect("reconnected entry policy")
                .auto_reconnect
        );
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
        assert!(rt.state.error.is_none(), "{:?}", rt.state.error);

        let quiet_until = std::time::Instant::now() + Duration::from_millis(150);
        while std::time::Instant::now() < quiet_until {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            2,
            "reconnected active entry spawned a hidden supervisor dial"
        );

        handle.update(|s, tx| {
            s.connections.clear();
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        drop(rt);
        tokio::time::timeout(Duration::from_secs(3), server)
            .await
            .expect("mock gateway should close after registry clear")
            .unwrap();
        accept_task.abort();
        let _ = accept_task.await;
    }
}
