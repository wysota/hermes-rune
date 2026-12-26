//! Serde models for the subset of the Hermes gateway OpenRPC contract used by Phase 0.
//!
//! Hermes adds fields in minor releases, so response models ignore unknown keys and default
//! optional fields. Wire names match the OpenRPC contract in
//! `hermes-agent/apps/shared/src/gateway-contract.openrpc.json`.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

fn string_default<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn map_default<'de, D>(deserializer: D) -> Result<Map<String, Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Value>::deserialize(deserializer)?
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default())
}

fn string_map_default<'de, D>(deserializer: D) -> Result<HashMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value
        .and_then(|value| value.as_object().cloned())
        .map(|object| {
            object
                .into_iter()
                .filter_map(|(key, value)| value.as_str().map(|text| (key, text.to_owned())))
                .collect()
        })
        .unwrap_or_default())
}

fn vec_default<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

fn opt_vec_default<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<Vec<T>>::deserialize(deserializer)
}

/// Events arrive as a JSON-RPC notification whose params carry this envelope.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct GatewayEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub replay_epoch: Option<String>,
    /// Canonical owner stamp on session events; `session.interrupt` and `approval.respond` are
    /// fenced on this generation.
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default)]
    pub authority_epoch: Option<i64>,
    #[serde(default)]
    pub admission_id: Option<String>,
    #[serde(default)]
    pub replayed: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl GatewayEvent {
    pub fn new(kind: &str, session_id: Option<&str>, payload: Value) -> Self {
        Self {
            kind: kind.to_owned(),
            session_id: session_id.map(str::to_owned),
            payload,
            ..Self::default()
        }
    }
}

/// A client metadata block accepted by `client.capabilities` and `session.create`.
#[derive(Debug, Clone, Serialize)]
pub struct ClientIdentity {
    pub name: String,
    pub version: String,
    pub kind: String,
}

impl Default for ClientIdentity {
    fn default() -> Self {
        Self {
            name: "hermes-rune-spike".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            kind: "desktop".to_owned(),
        }
    }
}

/// Result of `client.capabilities`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CapabilitiesResult {
    #[serde(default)]
    pub server_requests: Vec<String>,
    #[serde(default)]
    pub declines_not_shown: bool,
    #[serde(default)]
    pub canonical_clarify_batch: bool,
}

/// Parsed `hermes gateway attach --json` output. The ticket and protocols are credentials and
/// must not be logged.
#[derive(Clone, Default, Deserialize)]
pub struct AttachInfo {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub reason_code: Option<String>,
    #[serde(default)]
    pub endpoint: Option<AttachEndpoint>,
}

impl std::fmt::Debug for AttachInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachInfo")
            .field("url", &self.url)
            .field("ticket", &self.ticket.as_ref().map(|_| "<redacted>"))
            .field(
                "protocols",
                &format_args!("<{} values>", self.protocols.len()),
            )
            .field("protocol", &self.protocol)
            .field("state", &self.state)
            .field("detail", &self.detail)
            .field("reason_code", &self.reason_code)
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AttachEndpoint {
    #[serde(default)]
    pub api_origin: Option<String>,
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub control_home: Option<String>,
    #[serde(default)]
    pub runtime_protocol: Option<u32>,
}

/// Sources Hermes Desktop omits from sidebar recents: scheduled runs, editor/ACP sessions,
/// kanban workers, one-shot commands, delegate children and tool-only runs. Messaging platforms
/// stay in this client's flat list with their source badge.
pub const NON_CHAT_SESSION_SOURCES: &[&str] =
    &["acp", "cron", "kanban", "oneshot", "subagent", "tool"];

/// One sidebar row. The REST API and the `projects.tree` gateways share this shape. The gateway
/// spells the identifier both `id` and `session_id` depending on the method, so both are read.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SessionRow {
    #[serde(default)]
    pub id: String,
    /// Some gateway methods spell the identifier `session_id` instead of `id`.
    #[serde(default, rename = "session_id")]
    pub gateway_session_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub title: String,
    #[serde(default, deserialize_with = "string_default")]
    pub preview: String,
    #[serde(default, deserialize_with = "string_default")]
    pub source: String,
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default)]
    pub message_count: i64,
    #[serde(default)]
    pub started_at: f64,
    #[serde(default)]
    pub ended_at: Option<f64>,
    #[serde(default)]
    pub last_active: Option<f64>,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub cwd: Option<String>,
}

impl SessionRow {
    /// The durable identifier regardless of which spelling the gateway used.
    pub fn key(&self) -> &str {
        if !self.id.is_empty() {
            &self.id
        } else {
            &self.gateway_session_id
        }
    }

    /// Recency timestamp used for ordering; servers disagree on which field is populated.
    pub fn recency(&self) -> f64 {
        self.last_active
            .or(self.ended_at)
            .filter(|v| *v > 0.0)
            .unwrap_or(self.started_at)
    }

    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            "Untitled session"
        } else {
            self.title.trim()
        }
    }

    /// Whether the row belongs to a conversation source the sidebar lists (not an internal
    /// non-conversation source).
    pub fn is_chat_source(&self) -> bool {
        let source = self.source.trim();
        !NON_CHAT_SESSION_SOURCES
            .iter()
            .any(|excluded| source.eq_ignore_ascii_case(excluded))
    }

    /// Whether the sidebar recents list should show this row (not archived and not an internal
    /// non-conversation source).
    pub fn is_listed_session(&self) -> bool {
        !self.archived && self.is_chat_source()
    }

    /// Whether the sidebar archive view should show this row.
    pub fn is_archived_session(&self) -> bool {
        self.archived && self.is_chat_source()
    }
}

/// Per-model capabilities reported by `model.options` (`ModelCapabilities` in the canonical
/// contract). Missing fields default so older gateways that omit the map still work.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelCapabilities {
    #[serde(default)]
    pub fast: bool,
    #[serde(default)]
    pub ultrafast: bool,
    #[serde(default)]
    pub daybreak: bool,
    #[serde(default)]
    pub context_window: Option<i64>,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub can_disable_reasoning: Option<bool>,
    #[serde(default)]
    pub reasoning_efforts: Option<Vec<String>>,
}

/// One provider row from `model.options`; `models` is the list of selectable model ids.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelProvider {
    #[serde(default, deserialize_with = "string_default")]
    pub slug: String,
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub is_current: Option<bool>,
    #[serde(default)]
    pub authenticated: Option<bool>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub capabilities: Option<HashMap<String, ModelCapabilities>>,
}

impl ModelProvider {
    pub fn capabilities_for(&self, model: &str) -> Option<&ModelCapabilities> {
        self.capabilities
            .as_ref()
            .and_then(|models| models.get(model))
    }
}

/// Result of `model.options`: the provider/model catalog plus the model currently selected for
/// the requested session (or the profile default when no session was named).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelOptionsResult {
    #[serde(default)]
    pub providers: Vec<ModelProvider>,
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default, deserialize_with = "string_default")]
    pub provider: String,
}

/// Receipt of `session.mutate {operation:"model"}`. Some guarded models answer
/// `confirmation_required` (with `confirm_message`/`confirm`) and write nothing.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelMutationReceipt {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    /// Present on a committed `reasoning` mutation receipt.
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub confirm_required: bool,
    #[serde(default)]
    pub confirm_message: Option<String>,
    /// `rewind` receipts also carry the rewound count and boundary ids.
    #[serde(default)]
    pub rewound_count: Option<i64>,
    #[serde(default)]
    pub target_message: Option<Value>,
    #[serde(default)]
    pub new_head_id: Option<i64>,
    #[serde(default)]
    pub replacement_message_id: Option<i64>,
    /// Guarded model switch confirmation token and target (nothing written until resent with it).
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default)]
    pub target_model: Option<String>,
    #[serde(default)]
    pub target_provider: Option<String>,
    /// Branch mutation receipt fields.
    #[serde(default)]
    pub branched_session_id: Option<String>,
    #[serde(default)]
    pub copied_messages: Option<i64>,
    #[serde(default)]
    pub title: Option<String>,
}

/// Receipt of `image.attach_bytes` / `image.attach` (an image queued for the next turn).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AttachedImageResult {
    #[serde(default)]
    pub attached: bool,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub count: Option<i64>,
}

/// Receipt of `file.attach`; `ref_text` is the `@file:` reference prepended to the prompt.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileAttachResult {
    #[serde(default)]
    pub attached: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub path: String,
    #[serde(default, deserialize_with = "string_default")]
    pub ref_path: String,
    #[serde(default, deserialize_with = "string_default")]
    pub ref_text: String,
    #[serde(default)]
    pub message: Option<String>,
}

/// Receipt of `session.steer` / `session.redirect`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionCorrectionResult {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub text: String,
}

/// Result of a session-scoped `config.set` (used for `/fast`, whose value is a tier word).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigSetReceipt {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub deferred: Option<bool>,
}

/// One gateway profile/bot from `profiles.list`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileRow {
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub path: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default, deserialize_with = "string_default")]
    pub description: String,
    #[serde(default, deserialize_with = "string_default")]
    pub display_name: String,
    /// Bot Mode presentation metadata from `profile.yaml` (`ui_meta["hermes-bots"]`).
    #[serde(default, deserialize_with = "map_default")]
    pub ui_meta: Map<String, Value>,
    /// Per-ui_meta-key compare-and-swap revisions.
    #[serde(default)]
    pub ui_meta_revisions: HashMap<String, i64>,
    /// Whether the profile has a gateway-side `avatar` asset.
    #[serde(default)]
    pub has_avatar: bool,
}

impl ProfileRow {
    /// The merged `ui_meta["hermes-bots"]` object, if the roster included one.
    pub fn bot_meta(&self) -> Map<String, Value> {
        self.ui_meta
            .get("hermes-bots")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    /// Revision of the `hermes-bots` CAS key when the gateway reported revisions.
    pub fn bot_meta_revision(&self) -> Option<i64> {
        self.ui_meta_revisions.get("hermes-bots").copied()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesListResult {
    #[serde(default)]
    pub profiles: Vec<ProfileRow>,
}

/// Answer of `profiles.create` (WS create/duplicate).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesCreateResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub path: String,
    #[serde(default)]
    pub soul_written: bool,
    #[serde(default)]
    pub model_set: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Per-key conflict reported by `profiles.configure`'s compare-and-swap.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UiMetaConflict {
    #[serde(default)]
    pub expected: Value,
    #[serde(default)]
    pub actual: i64,
}

/// Per-section outcome of `profiles.configure`; only sent sections appear.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesConfigureApplied {
    #[serde(default)]
    pub ui_meta: Option<bool>,
    #[serde(default)]
    pub ui_meta_revisions: Option<HashMap<String, i64>>,
    #[serde(default)]
    pub ui_meta_conflicts: Option<HashMap<String, UiMetaConflict>>,
    #[serde(default)]
    pub soul: Option<bool>,
    #[serde(default)]
    pub description: Option<bool>,
    #[serde(default)]
    pub model: Option<bool>,
    #[serde(default)]
    pub skills: Option<bool>,
    #[serde(default)]
    pub toolsets: Option<bool>,
    #[serde(default)]
    pub mcp_servers: Option<bool>,
}

/// Answer of `profiles.configure`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesConfigureResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub applied: ProfilesConfigureApplied,
    #[serde(default)]
    pub confirm_required: Option<bool>,
    #[serde(default)]
    pub confirm_message: Option<String>,
}

/// Answer of `profiles.set_asset`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesSetAssetResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub asset: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub removed: Option<i64>,
}

/// Answer of `profiles.get_asset`; absent asset is `found: false`, not an error.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesGetAssetResult {
    #[serde(default)]
    pub found: bool,
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub data: Option<String>,
}

/// One installed skill in the profile editor snapshot.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SkillEntry {
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
}

/// One configurable CLI toolset in the profile editor snapshot.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ToolsetEntry {
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub label: String,
    #[serde(default, deserialize_with = "string_default")]
    pub description: String,
    #[serde(default)]
    pub tool_count: i64,
    #[serde(default)]
    pub enabled: bool,
}

/// One MCP server configured for the profile.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct McpServerEntry {
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub transport: String,
}

/// Answer of `profiles.describe` (editor snapshot with soul, model pin, capabilities and tools).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilesDescribeResult {
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub description: String,
    #[serde(default, deserialize_with = "string_default")]
    pub soul: String,
    #[serde(default)]
    pub model: ProfileModelPin,
    #[serde(default, deserialize_with = "vec_default")]
    pub skills: Vec<SkillEntry>,
    #[serde(default, deserialize_with = "vec_default")]
    pub toolsets: Vec<ToolsetEntry>,
    #[serde(default)]
    pub toolsets_pinned: bool,
    #[serde(default, deserialize_with = "vec_default")]
    pub mcp_servers: Vec<McpServerEntry>,
}

/// One field in `GET /api/config/schema`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigFieldSchema {
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub options: Vec<Value>,
    #[serde(default)]
    pub searchable: Option<bool>,
    #[serde(default)]
    pub clearable: Option<bool>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

/// Answer of `GET /api/config/schema`: field metadata keyed by dotted config path.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigSchemaResponse {
    #[serde(default, deserialize_with = "map_default")]
    pub fields: Map<String, Value>,
    #[serde(default, deserialize_with = "vec_default")]
    pub category_order: Vec<String>,
}

impl ConfigSchemaResponse {
    /// Typed fields after tolerating malformed or unknown per-field entries.
    pub fn fields_map(&self) -> HashMap<String, ConfigFieldSchema> {
        self.fields
            .iter()
            .filter_map(|(key, value)| {
                serde_json::from_value::<ConfigFieldSchema>(value.clone())
                    .ok()
                    .map(|field| (key.clone(), field))
            })
            .collect()
    }
}

/// Per-profile default model pin.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileModelPin {
    #[serde(default, deserialize_with = "string_default")]
    pub provider: String,
    #[serde(default, deserialize_with = "string_default")]
    pub default: String,
}

/// WebSocket `session.list` answer used for profile-scoped session listings.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionListResult {
    #[serde(default)]
    pub sessions: Vec<SessionRow>,
}

/// Answer of `session.events.since`: recorded event frames after the last seen seq on reconnect.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionEventsSinceResult {
    #[serde(default)]
    pub events: Vec<Value>,
    #[serde(default)]
    pub latest_seq: i64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub epoch: String,
}

/// Receipts for session management mutations/results.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionCompressResult {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub removed: Option<i64>,
    #[serde(default)]
    pub before_messages: Option<i64>,
    #[serde(default)]
    pub after_messages: Option<i64>,
    #[serde(default)]
    pub compressed: Option<bool>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub messages: Option<Vec<TranscriptMessage>>,
    #[serde(default)]
    pub info: Option<SessionInfoLite>,
}

/// Response of the REST session list (`GET /api/sessions`), the authoritative paged listing.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PaginatedSessions {
    #[serde(default)]
    pub sessions: Vec<SessionRow>,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectsTreeResult {
    #[serde(default)]
    pub projects: Vec<ProjectNode>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectNode {
    #[serde(default)]
    pub id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub label: String,
    #[serde(default, rename = "previewSessions")]
    pub preview_sessions: Vec<SessionRow>,
    #[serde(default, rename = "shelfSessions")]
    pub shelf_sessions: Vec<SessionRow>,
    #[serde(default)]
    pub repos: Vec<ProjectRepo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectRepo {
    #[serde(default)]
    pub id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub label: String,
    #[serde(default)]
    pub groups: Vec<ProjectLane>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectLane {
    #[serde(default)]
    pub id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub label: String,
    #[serde(default)]
    pub sessions: Vec<SessionRow>,
}

/// Flatten the projects tree into one deduplicated, most-recent-first session list. Sessions with
/// no identifier are dropped. Cron/archived rows remain (the caller may filter them).
pub fn flatten_project_sessions(tree: &ProjectsTreeResult, limit: usize) -> Vec<SessionRow> {
    let mut rows: Vec<SessionRow> = Vec::new();
    let mut push = |session: &SessionRow| {
        let key = session.key();
        if key.is_empty() {
            return;
        }
        if let Some(existing) = rows.iter_mut().find(|row| row.id == key) {
            // Prefer the richer copy when duplicate rows appear in preview and lane lists.
            if existing.title.trim().is_empty() && !session.title.trim().is_empty() {
                *existing = session.clone();
                existing.id = key.to_owned();
            }
            return;
        }
        let mut normalized = session.clone();
        normalized.id = key.to_owned();
        rows.push(normalized);
    };
    for project in &tree.projects {
        for session in &project.preview_sessions {
            push(session);
        }
        for session in &project.shelf_sessions {
            push(session);
        }
        for repo in &project.repos {
            for lane in &repo.groups {
                for session in &lane.sessions {
                    push(session);
                }
            }
        }
    }
    rows.sort_by(|a, b| {
        b.recency()
            .partial_cmp(&a.recency())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows.truncate(limit);
    rows
}

/// `projects.tree` is paged and a project node may omit sessions it has not loaded. This helper
/// reports how many distinct sessions the response actually carried.
pub fn count_tree_sessions(tree: &ProjectsTreeResult) -> usize {
    flatten_project_sessions(tree, usize::MAX).len()
}

/// Ids of every session the tree places under project `project_id`, across its preview, shelf and
/// repository lanes. A session can appear in several places; it counts once.
pub fn project_session_ids(
    tree: &ProjectsTreeResult,
    project_id: &str,
) -> std::collections::BTreeSet<String> {
    let mut ids = std::collections::BTreeSet::new();
    let Some(project) = tree
        .projects
        .iter()
        .find(|project| project.id == project_id)
    else {
        return ids;
    };
    let sessions = project
        .preview_sessions
        .iter()
        .chain(project.shelf_sessions.iter())
        .chain(
            project
                .repos
                .iter()
                .flat_map(|repo| repo.groups.iter())
                .flat_map(|lane| lane.sessions.iter()),
        );
    for session in sessions {
        let key = session.key();
        if !key.is_empty() {
            ids.insert(key.to_owned());
        }
    }
    ids
}

/// One project choice for the sidebar selector: id, label and how many distinct sessions it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectChoice {
    pub id: String,
    pub label: String,
    pub sessions: usize,
}

/// Projects of the tree that have a usable id, in tree order, with their session counts.
pub fn project_choices(tree: &ProjectsTreeResult) -> Vec<ProjectChoice> {
    tree.projects
        .iter()
        .filter(|project| !project.id.trim().is_empty())
        .map(|project| ProjectChoice {
            id: project.id.clone(),
            label: if project.label.trim().is_empty() {
                project.id.clone()
            } else {
                project.label.trim().to_owned()
            },
            sessions: project_session_ids(tree, &project.id).len(),
        })
        .collect()
}

/// A row of the durable transcript, as returned by `session.history` / `session.resume`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TranscriptMessage {
    #[serde(default, deserialize_with = "string_default")]
    pub role: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub content: Option<Value>,
    /// Display-only projection of `content` supplied by newer gateways (for example a system
    /// notice whose model-facing text is not what the user should see). Falls back to `content`.
    #[serde(default)]
    pub display_content: Option<Value>,
    /// Model reasoning persisted on an assistant row (`reasoning`, `reasoning_content` or
    /// structured `reasoning_details`); `display_reasoning` wins when the gateway projects it.
    #[serde(default)]
    pub reasoning: Option<Value>,
    #[serde(default)]
    pub reasoning_content: Option<Value>,
    #[serde(default)]
    pub reasoning_details: Option<Value>,
    #[serde(default)]
    pub display_reasoning: Option<Value>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub timestamp: Option<f64>,
    /// Durable row id: `row_id` in `session.history`, `id` in raw REST transcript rows.
    #[serde(default, alias = "id")]
    pub row_id: Option<i64>,
    #[serde(default, alias = "tool_name")]
    pub name: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub args: Option<Value>,
    #[serde(default)]
    pub labels: Vec<ToolLabel>,
    #[serde(default)]
    pub display_kind: Option<String>,
    #[serde(default)]
    pub display_metadata: Option<Value>,
    /// Stored marker for an in-process compressed summary carrier (`_compressed_summary`).
    #[serde(default, rename = "_compressed_summary")]
    pub compressed_summary: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ToolLabel {
    #[serde(default, deserialize_with = "string_default")]
    pub text: String,
    #[serde(default, deserialize_with = "string_default")]
    pub action: String,
    #[serde(default, deserialize_with = "string_default")]
    pub app: String,
    #[serde(default, deserialize_with = "string_default")]
    pub preview: String,
    #[serde(default, deserialize_with = "string_default")]
    pub emoji: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionHistoryResult {
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub messages: Vec<TranscriptMessage>,
}

/// Response of the REST transcript endpoint (`GET /api/sessions/{id}/messages`). Unlike the
/// compact `session.history` projection, these display rows retain each tool result in `content`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionMessagesResult {
    #[serde(default)]
    pub session_id: String,
    /// Page rows. The list key is `messages` on the desktop contract and `data` in the list envelope
    /// that the REST route returns for `order=latest` pages (HER-249); both are read.
    #[serde(default, alias = "data")]
    pub messages: Vec<TranscriptMessage>,
    /// Paging metadata for `order=latest` pages: pass `next_cursor` back as `before_cursor` for the
    /// next older page while `has_more` is true.
    #[serde(default)]
    pub pagination: Option<TranscriptPagination>,
}

/// Cursor metadata of a transcript page (`pagination` in the REST envelope).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct TranscriptPagination {
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionCreateResult {
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub stored_session_id: String,
    #[serde(default)]
    pub messages: Vec<TranscriptMessage>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub info: Option<SessionInfoLite>,
}

/// The model/provider and live policy fields of a session snapshot's `info` block.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionInfoLite {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub reasoning_effort_wire: Option<String>,
    #[serde(default)]
    pub fast: Option<bool>,
    #[serde(default)]
    pub service_tier: Option<String>,
    /// Forwarded-owner partial list of pending admissions (canonical snapshots carry `pending`).
    #[serde(default, deserialize_with = "opt_vec_default")]
    pub pending_submissions: Option<Vec<AdmissionStatus>>,
    /// True while a person's Stop holds the queued input until `prompt.resume_queue`.
    #[serde(default)]
    pub queue_held: Option<bool>,
    #[serde(default)]
    pub replay_epoch: Option<String>,
    #[serde(default)]
    pub last_sequence: Option<i64>,
}

/// One unanswered server→client request re-delivered in a resume snapshot.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OpenRequestEntry {
    #[serde(default, deserialize_with = "string_default")]
    pub id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionResumeResult {
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
    #[serde(default)]
    pub stored_session_id: Option<String>,
    #[serde(default)]
    pub messages: Vec<TranscriptMessage>,
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub messages_omitted: Option<bool>,
    #[serde(default)]
    pub pending_approval: Option<Value>,
    /// Canonical snapshot's queue of pending admissions in owner FIFO order.
    #[serde(default, deserialize_with = "opt_vec_default")]
    pub pending: Option<Vec<AdmissionStatus>>,
    /// True while a person's Stop holds the queue until `prompt.resume_queue`.
    #[serde(default)]
    pub queue_held: Option<bool>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    /// Canonical snapshots include outstanding approval/clarify prompts and the replay watermark.
    #[serde(default)]
    pub prompts: Vec<Value>,
    #[serde(default)]
    pub last_sequence: Option<i64>,
    #[serde(default)]
    pub replay_epoch: Option<String>,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub session_key: Option<String>,
    #[serde(default)]
    pub subscription_id: Option<String>,
    #[serde(default)]
    pub info: Option<SessionInfoLite>,
    /// Unanswered server→client requests to re-deliver to card handlers after reconnect.
    #[serde(default)]
    pub open_requests: Vec<OpenRequestEntry>,
}

/// One hit returned by `session.search` (or the gateway session-search REST endpoint).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionSearchHit {
    #[serde(default, deserialize_with = "string_default", alias = "session_id")]
    pub id: String,
    #[serde(default, alias = "profile")]
    pub profile: Option<String>,
    #[serde(default)]
    pub lineage_root: Option<String>,
    #[serde(default, deserialize_with = "string_default")]
    pub snippet: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default, deserialize_with = "string_default")]
    pub source: String,
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default, deserialize_with = "string_default")]
    pub title: String,
    #[serde(default, deserialize_with = "string_default")]
    pub preview: String,
    #[serde(default)]
    pub session_started: Option<f64>,
    #[serde(default)]
    pub last_active: Option<f64>,
    #[serde(default)]
    pub message_count: Option<i64>,
    #[serde(default)]
    pub is_default_profile: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionSearchHit {
    pub fn session_id(&self) -> &str {
        self.id.trim()
    }

    pub fn title_or_id(&self) -> String {
        if !self.title.trim().is_empty() {
            self.title.trim().to_owned()
        } else if !self.preview.trim().is_empty() {
            self.preview.trim().to_owned()
        } else {
            self.id.clone()
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionSearchResult {
    #[serde(default, alias = "sessions", alias = "hits")]
    pub results: Vec<SessionSearchHit>,
    #[serde(default)]
    pub total: Option<i64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `session.export`: rendered `/save` body and its suggested file name; the client writes it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionExportResult {
    #[serde(default, deserialize_with = "string_default")]
    pub format: String,
    #[serde(default, deserialize_with = "string_default")]
    pub filename: String,
    #[serde(default, deserialize_with = "string_default")]
    pub content: String,
}

/// `session.info`: current snapshot metadata of one stored/live session.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionInfoResult {
    #[serde(default, alias = "session_id", deserialize_with = "string_default")]
    pub id: String,
    #[serde(default)]
    pub stored_session_id: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub reasoning_effort_wire: Option<String>,
    #[serde(default)]
    pub fast: Option<bool>,
    #[serde(default)]
    pub service_tier: Option<String>,
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub last_sequence: Option<i64>,
    #[serde(default)]
    pub replay_epoch: Option<String>,
    #[serde(default)]
    pub context_length: Option<i64>,
    #[serde(default)]
    pub usage: Option<Value>,
    #[serde(default)]
    pub project: Option<Value>,
    #[serde(default)]
    pub enabled_toolsets: Vec<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionInfoResult {
    pub fn info_lite(&self) -> Option<SessionInfoLite> {
        let info = SessionInfoLite {
            model: self.model.clone(),
            provider: self.provider.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            reasoning_effort_wire: self.reasoning_effort_wire.clone(),
            fast: self.fast,
            service_tier: self.service_tier.clone(),
            ..SessionInfoLite::default()
        };
        (info.model.is_some()
            || info.provider.is_some()
            || info.reasoning_effort.is_some()
            || info.fast.is_some()
            || info.service_tier.is_some())
        .then_some(info)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionActiveItem {
    #[serde(default)]
    pub current: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub session_key: String,
    #[serde(default, deserialize_with = "string_default")]
    pub title: String,
    #[serde(default, deserialize_with = "string_default")]
    pub preview: String,
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub message_count: i64,
    #[serde(default)]
    pub last_active: f64,
    #[serde(default)]
    pub started_at: f64,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionActiveListResult {
    #[serde(default)]
    pub sessions: Vec<SessionActiveItem>,
}

/// `session.activate` returns the same canonical snapshot shape as `session.resume`.
pub type SessionActivateResult = SessionResumeResult;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionDetachResult {
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub subscription_id: String,
    #[serde(default)]
    pub detached: bool,
}

/// One row of a paged durable transcript (`session.transcript`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StoredTranscriptRow {
    #[serde(default, alias = "row_id")]
    pub row_id: Option<i64>,
    #[serde(default, deserialize_with = "string_default")]
    pub role: String,
    #[serde(default, deserialize_with = "string_default")]
    pub row_kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub content: Option<Value>,
    #[serde(default)]
    pub timestamp: Option<f64>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub display_kind: Option<String>,
    #[serde(default)]
    pub compacted_messages: Option<i64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl StoredTranscriptRow {
    /// Best-effort display text used for transcript search.
    pub fn display_text(&self) -> String {
        if let Some(text) = self
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return text.to_owned();
        }
        match &self.content {
            Some(Value::String(text)) => text.trim().to_owned(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|part| {
                    part.as_str()
                        .or_else(|| part.get("text").and_then(Value::as_str))
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Some(Value::Object(map)) => map
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StoredTranscriptResult {
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
    #[serde(default)]
    pub rows: Vec<StoredTranscriptRow>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub reset: bool,
    #[serde(default)]
    pub available: Option<bool>,
    #[serde(default)]
    pub running: Option<bool>,
    #[serde(default)]
    pub subagent_id: Option<String>,
    #[serde(default)]
    pub child_session_id: Option<String>,
}

/// Session reference carried by canonical admission receipts (`ref` on the wire).
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct AdmissionRef {
    #[serde(default, deserialize_with = "string_default")]
    pub profile_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
}

/// Detached-worker check window on a held/unknown admission: epoch seconds and time left, on the
/// owner clock. Expiry ends automatic checks, never the hold itself.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DetachedHold {
    #[serde(default)]
    pub first_detected_at: f64,
    #[serde(default)]
    pub check_deadline_at: f64,
    #[serde(default)]
    pub remaining_s: f64,
}

/// One admission receipt (`prompt.submit`, `prompt.receipt`, `prompt.cancel`,
/// `prompt.replace_queued`, `prompt.resolve_unknown`) or one pending row from a canonical snapshot
/// (`session.resume` `pending`, `session.info` `pending_submissions`). Pending rows carry `text`
/// or `user`, `controls` (`steer`, `replace`), `steering` and an optional `detached_hold`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdmissionStatus {
    #[serde(default, deserialize_with = "string_default")]
    pub admission_id: String,
    #[serde(default, rename = "ref")]
    pub session_ref: Option<AdmissionRef>,
    #[serde(default)]
    pub sequence: Option<i64>,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub authority_epoch: Option<i64>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default, deserialize_with = "vec_default")]
    pub cancelled_input_ids: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub terminal_input_ids: Vec<String>,
    /// Pending-row fields.
    #[serde(default, deserialize_with = "string_default")]
    pub input_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub text: String,
    /// Forwarded-owner pending projection names the text `user`.
    #[serde(default, deserialize_with = "string_default")]
    pub user: String,
    #[serde(default, deserialize_with = "vec_default")]
    pub controls: Vec<String>,
    #[serde(default)]
    pub steering: Option<bool>,
    #[serde(default)]
    pub detached_hold: Option<DetachedHold>,
    #[serde(default)]
    pub automation: Option<bool>,
    #[serde(default)]
    pub display_kind: Option<String>,
}

impl AdmissionStatus {
    pub fn display_text(&self) -> &str {
        if !self.text.trim().is_empty() {
            self.text.trim()
        } else {
            self.user.trim()
        }
    }

    pub fn is_pending(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "started" | "unknown")
    }

    pub fn supports_control(&self, control: &str) -> bool {
        self.controls.iter().any(|item| item == control)
    }
}

/// `prompt.receipt`: an `AdmissionStatus` plus optional settled result/usage and steer evidence.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromptReceiptResult {
    #[serde(flatten)]
    pub admission: AdmissionStatus,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub usage: Option<Value>,
    #[serde(default)]
    pub steer_evidence: Option<String>,
}

/// `prompt.recheck_detached_hold`: whether a held execution still looks alive (`alive`, `dead`,
/// or `unverified`). Never discards or re-runs its input.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromptRecheckDetachedHoldResult {
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
}

/// Result of `prompt.submit`: the canonical admission receipt plus the legacy fields older
/// gateways use (`user_row_id`, `queued`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromptSubmitResult {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub user_row_id: Option<i64>,
    #[serde(default)]
    pub queued: Option<bool>,
    #[serde(default, deserialize_with = "string_default_option")]
    pub admission_id: Option<String>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default, rename = "ref")]
    pub session_ref: Option<AdmissionRef>,
    #[serde(default)]
    pub sequence: Option<i64>,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub authority_epoch: Option<i64>,
    #[serde(default, deserialize_with = "vec_default")]
    pub cancelled_input_ids: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub terminal_input_ids: Vec<String>,
}

fn string_default_option<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.filter(|value| !value.trim().is_empty()))
}

impl PromptSubmitResult {
    /// Canonical pending admission carried by this receipt, when the response names one and its
    /// status is still pending (`queued`, `started`, `unknown`).
    pub fn queued_admission(&self, fallback_text: &str) -> Option<AdmissionStatus> {
        let admission_id = self.admission_id.clone()?;
        let status = self
            .status
            .as_deref()
            .map(str::trim)
            .filter(|status| matches!(*status, "queued" | "started" | "unknown"))
            .unwrap_or_else(|| {
                if self.queued == Some(true) {
                    "queued"
                } else {
                    ""
                }
            });
        if status.is_empty() {
            return None;
        }
        Some(AdmissionStatus {
            admission_id,
            session_ref: self.session_ref.clone(),
            sequence: self.sequence,
            status: status.to_owned(),
            outcome: self.outcome.clone(),
            authority_epoch: self.authority_epoch,
            execution_generation: self.execution_generation,
            cancelled_input_ids: self.cancelled_input_ids.clone(),
            terminal_input_ids: self.terminal_input_ids.clone(),
            text: fallback_text.to_owned(),
            user: fallback_text.to_owned(),
            ..AdmissionStatus::default()
        })
    }
}

/// One job of a batched scheduled-jobs approval card. `index` is the 1-based number named by the
/// answer's `include` list; `name` and `summary` are the redacted display lines.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ApprovalJob {
    #[serde(default)]
    pub index: i64,
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub summary: String,
}

impl ApprovalJob {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() {
            self.summary.trim()
        } else {
            self.name.trim()
        }
    }
}

/// Parameters for the `approval` server request and the canonical `approval.request` payload.
/// `extra` keeps kind-specific fields (`path`, `host`, `access`, `effect`, ...) available for the
/// card.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApprovalRequest {
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub request_id: String,
    /// Canonical approval prompts are identified by `prompt_id`; legacy server requests use
    /// `request_id`.
    #[serde(default)]
    pub prompt_id: Option<String>,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default, deserialize_with = "string_default")]
    pub command: String,
    #[serde(default, deserialize_with = "string_default")]
    pub description: String,
    #[serde(default, deserialize_with = "string_default")]
    pub tool_name: String,
    #[serde(default, deserialize_with = "string_default")]
    pub reason: String,
    #[serde(default, deserialize_with = "string_default")]
    pub risk: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub allow_session: Option<bool>,
    #[serde(default)]
    pub allow_permanent: Option<bool>,
    /// Whether a Smart DENY still lets the owner override this one operation (only once/deny).
    #[serde(default)]
    pub smart_denied: bool,
    /// Legacy/server-request card kind (`command`, `access`, `network`, `schedule`, ...).
    #[serde(default)]
    pub kind: Option<String>,
    /// Canonical prompt field carrying the card kind; `kind` on canonical events names the prompt
    /// type (`approval`) instead.
    #[serde(default)]
    pub approval_kind: Option<String>,
    /// One line saying which policy asked and what saved choices already cover.
    #[serde(default, deserialize_with = "string_default")]
    pub why: String,
    /// A batched schedule card's jobs (two or more); `include` names the kept 1-based indices.
    #[serde(default, deserialize_with = "vec_default")]
    pub jobs: Vec<ApprovalJob>,
    /// Optional structured edit details/preview (canonical `prompt.edit`).
    #[serde(default)]
    pub edit: Option<Value>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ApprovalRequest {
    pub fn from_params(params: &Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(params.clone())
    }

    /// Card kind: canonical `approval_kind` wins, then a legacy `kind` (ignoring the canonical
    /// prompt-type value `approval`), defaulting to a command approval.
    pub fn card_kind(&self) -> &str {
        self.approval_kind
            .as_deref()
            .map(str::trim)
            .filter(|kind| !kind.is_empty())
            .or_else(|| {
                self.kind
                    .as_deref()
                    .map(str::trim)
                    .filter(|kind| !kind.is_empty() && *kind != "approval")
            })
            .unwrap_or("command")
    }

    pub fn is_schedule_kind(&self) -> bool {
        matches!(self.card_kind(), "schedule" | "schedule_edit")
    }

    pub fn is_batched_schedule(&self) -> bool {
        !self.batched_jobs().is_empty()
    }

    /// Valid 1-based jobs of a batched schedule card. A single job (or malformed rows) is a plain
    /// one-job card, matching the Desktop contract.
    pub fn batched_jobs(&self) -> Vec<&ApprovalJob> {
        let jobs: Vec<&ApprovalJob> = self.jobs.iter().filter(|job| job.index > 0).collect();
        if jobs.len() >= 2 { jobs } else { Vec::new() }
    }

    /// The choices to show, in the server's order. Falls back to the safe pair when an older
    /// backend omitted the list. Smart-DENY cards and `allow_permanent: false` hide
    /// `session`/`always`; `allow_session: false` hides `session`.
    pub fn offered_choices(&self) -> Vec<String> {
        let raw = if self.choices.is_empty() {
            vec!["once".to_owned(), "deny".to_owned()]
        } else {
            self.choices.clone()
        };
        let allow_session = self.allow_session.unwrap_or(true) && !self.smart_denied;
        let allow_permanent = self.allow_permanent.unwrap_or(true) && !self.smart_denied;
        let mut offered: Vec<String> = raw
            .into_iter()
            .filter(|choice| match choice.as_str() {
                "session" => allow_session,
                "always" => allow_permanent,
                _ => true,
            })
            .collect();
        if offered.is_empty() {
            offered.push("deny".to_owned());
        }
        offered
    }

    /// Human-readable text of the server's optional `edit` details, when the prompt carried any.
    pub fn edit_summary(&self) -> Option<String> {
        let edit = self.edit.as_ref()?;
        match edit {
            Value::Null => None,
            Value::String(text) if text.trim().is_empty() => None,
            Value::String(text) => Some(text.trim().to_owned()),
            Value::Object(map) if map.is_empty() => None,
            Value::Object(map) => Some(
                map.iter()
                    .map(|(key, value)| {
                        let value = value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string());
                        format!("{key}: {value}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Value::Array(items) if items.is_empty() => None,
            Value::Array(items) => Some(
                items
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            other => Some(other.to_string()),
        }
    }

    /// A short human-readable subject for the card.
    pub fn subject(&self) -> String {
        if !self.command.trim().is_empty() {
            return self.command.trim().to_owned();
        }
        if let Some(path) = self.path.as_deref().filter(|p| !p.trim().is_empty()) {
            return path.trim().to_owned();
        }
        if let Some(host) = self.host.as_deref().filter(|h| !h.trim().is_empty()) {
            return host.trim().to_owned();
        }
        self.description.trim().to_owned()
    }
}

/// One question of a clarify prompt. A single-question prompt is normalized to this shape by
/// [`ClarifyPrompt::normalized_questions`] (the gateway sends one question card per question
/// unless the batch capability is negotiated).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClarifyQuestion {
    #[serde(default, deserialize_with = "string_default")]
    pub qid: String,
    #[serde(default, deserialize_with = "string_default")]
    pub question: String,
    #[serde(default, deserialize_with = "vec_default")]
    pub choices: Vec<String>,
    #[serde(default)]
    pub multi_select: Option<bool>,
}

impl ClarifyQuestion {
    pub fn allows_multiple(&self) -> bool {
        self.multi_select.unwrap_or(false) && !self.choices.is_empty()
    }
}

/// A canonical `clarify.request` event payload or one entry of a resume snapshot's `prompts`.
/// Older single-question payloads carry `question`/`choices`/`multi_select`; batch payloads carry
/// `questions[]` and optionally the `answers` already locked on the owner.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ClarifyPrompt {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default, deserialize_with = "string_default")]
    pub session_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub prompt_id: String,
    #[serde(default)]
    pub execution_generation: Option<i64>,
    #[serde(default, deserialize_with = "string_default")]
    pub question: String,
    #[serde(default, deserialize_with = "vec_default")]
    pub choices: Vec<String>,
    #[serde(default)]
    pub multi_select: Option<bool>,
    #[serde(default, deserialize_with = "vec_default")]
    pub questions: Vec<ClarifyQuestion>,
    #[serde(default, deserialize_with = "string_map_default")]
    pub answers: HashMap<String, String>,
    #[serde(default)]
    pub timeout_s: Option<f64>,
    #[serde(default)]
    pub created_at: Option<f64>,
    #[serde(default)]
    pub deadline_at: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ClarifyPrompt {
    pub fn from_params(params: &Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(params.clone())
    }

    /// True when the payload itself carried a batch `questions[]` array (and therefore is
    /// answered through `clarify.lock` per question on gateways that support it).
    pub fn is_batch(&self) -> bool {
        !self.questions.is_empty()
    }

    /// Non-empty questions in display order. A legacy single-question payload becomes a one item
    /// list whose `qid` is the prompt id (matching Desktop's `canonicalPromptParams`).
    pub fn normalized_questions(&self) -> Vec<ClarifyQuestion> {
        let mut normalized: Vec<ClarifyQuestion> = self
            .questions
            .iter()
            .filter_map(|question| {
                let text = question.question.trim();
                if text.is_empty() {
                    return None;
                }
                let choices: Vec<String> = question
                    .choices
                    .iter()
                    .filter(|choice| !choice.trim().is_empty())
                    .cloned()
                    .collect();
                let qid = question.qid.trim();
                Some(ClarifyQuestion {
                    qid: if qid.is_empty() {
                        format!("question-{text}")
                    } else {
                        qid.to_owned()
                    },
                    question: text.to_owned(),
                    multi_select: Some(question.allows_multiple() && !choices.is_empty()),
                    choices,
                })
            })
            .collect();
        if !normalized.is_empty() {
            return normalized;
        }
        let text = self.question.trim();
        if text.is_empty() {
            return Vec::new();
        }
        let qid = if self.prompt_id.trim().is_empty() {
            "question-0".to_owned()
        } else {
            self.prompt_id.trim().to_owned()
        };
        normalized.push(ClarifyQuestion {
            qid,
            question: text.to_owned(),
            choices: self
                .choices
                .iter()
                .filter(|choice| !choice.trim().is_empty())
                .cloned()
                .collect(),
            multi_select: Some(self.multi_select.unwrap_or(false) && !self.choices.is_empty()),
        });
        normalized
    }
}

fn string_pairs_default<'de, D>(deserializer: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = Option::<Vec<Value>>::deserialize(deserializer)?.unwrap_or_default();
    let mut pairs = Vec::new();
    for value in values {
        let (name, meta) = match &value {
            Value::Array(items) => (
                items
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned(),
                items
                    .get(1)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned(),
            ),
            Value::Object(map) => (
                ["name", "command", "text"]
                    .iter()
                    .find_map(|key| map.get(*key).and_then(Value::as_str))
                    .unwrap_or("")
                    .trim()
                    .to_owned(),
                ["meta", "description", "summary"]
                    .iter()
                    .find_map(|key| map.get(*key).and_then(Value::as_str))
                    .unwrap_or("")
                    .trim()
                    .to_owned(),
            ),
            Value::String(name) => (name.trim().to_owned(), String::new()),
            other => (other.to_string(), String::new()),
        };
        if !name.is_empty() {
            pairs.push((name, meta));
        }
    }
    Ok(pairs)
}

/// One row of a slash-command popover from `complete.slash` or `complete.path`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct CompletionItem {
    #[serde(default, deserialize_with = "string_default")]
    pub text: String,
    #[serde(default, deserialize_with = "string_default")]
    pub display: String,
    #[serde(default, deserialize_with = "string_default")]
    pub meta: String,
    #[serde(default)]
    pub kind: Option<String>,
}

impl CompletionItem {
    /// Human-readable label falling back to the inserted text.
    pub fn label(&self) -> &str {
        if self.display.trim().is_empty() {
            &self.text
        } else {
            &self.display
        }
    }
}

/// `complete.slash` result. `replace_from` is the column the accepted item replaces from
/// (1 for the leading `/`; larger for argument completions).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CompleteSlashResult {
    #[serde(default)]
    pub items: Vec<CompletionItem>,
    #[serde(default)]
    pub replace_from: Option<usize>,
}

/// `complete.path` result.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CompletionItemsResult {
    #[serde(default)]
    pub items: Vec<CompletionItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandCatalogMeta {
    #[serde(default)]
    pub argument_mode: Option<String>,
    #[serde(default)]
    pub desktop: Option<String>,
    #[serde(default)]
    pub desktop_subcommands: Vec<String>,
    #[serde(default)]
    pub slash_exec: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandCategory {
    #[serde(default, deserialize_with = "string_default")]
    pub name: String,
    #[serde(default, deserialize_with = "string_pairs_default")]
    pub pairs: Vec<(String, String)>,
}

/// One flattened catalog row for the composer popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub text: String,
    pub meta: String,
    pub kind: Option<String>,
    pub group: Option<String>,
}

/// `commands.catalog` result. The gateway may answer categorized (`categories`) and/or with a
/// flat `pairs` list plus aliases/retired maps and per-command metadata.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct CommandsCatalogResult {
    #[serde(default, deserialize_with = "string_pairs_default")]
    pub pairs: Vec<(String, String)>,
    #[serde(default)]
    pub sub: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub canon: HashMap<String, String>,
    #[serde(default)]
    pub commands: HashMap<String, CommandCatalogMeta>,
    #[serde(default)]
    pub categories: Vec<CommandCategory>,
    #[serde(default)]
    pub skills: HashMap<String, Value>,
    #[serde(default)]
    pub skill_count: Option<i64>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub plugin_discovery_error: Option<String>,
    #[serde(default)]
    pub plugin_commands: HashMap<String, String>,
    #[serde(default)]
    pub plugin_busy_commands: Vec<String>,
    #[serde(default)]
    pub retired: HashMap<String, String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl CommandsCatalogResult {
    /// Flatten categories then uncategorized pairs, preserving order and dropping duplicates.
    pub fn entries(&self) -> Vec<CatalogEntry> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |text: String, meta: String, group: Option<String>| {
            let key = text.to_ascii_lowercase();
            if text.trim().is_empty() || !seen.insert(key) {
                return;
            }
            let kind = self.commands.get(&text).map(|meta| {
                if meta.slash_exec == Some(true)
                    || meta.desktop.is_some()
                    || meta.argument_mode.is_some()
                {
                    "command".to_owned()
                } else {
                    "skill".to_owned()
                }
            });
            entries.push(CatalogEntry {
                text,
                meta,
                kind,
                group,
            });
        };
        for category in &self.categories {
            for (text, meta) in &category.pairs {
                push(text.clone(), meta.clone(), Some(category.name.clone()));
            }
        }
        for (text, meta) in &self.pairs {
            push(text.clone(), meta.clone(), None);
        }
        entries
    }

    /// Resolve an alias or retired command name to its canonical name.
    pub fn canonical_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.canon.get(name).map(String::as_str).unwrap_or(name)
    }
}

/// `slash.exec` result (also the shape of `command.dispatch` directives). `kind` is `exec`,
/// `alias`, `plugin`, `send`, `skill` or `prefill`; `output`/`message`/`display`/`notice` are
/// displayed, while `message` is never sent as a prompt without explicit client handling.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SlashExecResult {
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub notice: Option<String>,
    #[serde(default)]
    pub goal_resume: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub attachments_used: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `command.dispatch` result has the same directive shape as `slash.exec`.
pub type CommandDispatchResult = SlashExecResult;

/// `prompt.history.list` result: previously submitted prompts for composer suggestions.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PromptHistoryListResult {
    #[serde(default)]
    pub entries: Vec<String>,
}

/// `prompt.history.add` result: `remembered: false` means the gateway dropped the prompt (blank,
/// repeated or credential-shaped) and the sender must not cache it for completion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct PromptHistoryAddResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub remembered: bool,
}

pub fn string_list(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

/// `session.usage`: token / context / cost counters for one session (the classic `/usage` row).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionUsageResult {
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default)]
    pub input: i64,
    #[serde(default)]
    pub output: i64,
    #[serde(default)]
    pub reasoning: i64,
    #[serde(default)]
    pub prompt: i64,
    #[serde(default)]
    pub completion: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub calls: i64,
    #[serde(default)]
    pub compressions: Option<i64>,
    #[serde(default)]
    pub context_used: Option<i64>,
    #[serde(default)]
    pub context_max: Option<i64>,
    #[serde(default)]
    pub context_percent: Option<i64>,
    #[serde(default)]
    pub context_source: Option<String>,
    #[serde(default)]
    pub context_estimated: Option<bool>,
    #[serde(default)]
    pub cache_hit_pct: Option<i64>,
    #[serde(default)]
    pub cache_read: Option<i64>,
    #[serde(default)]
    pub cache_write: Option<i64>,
    #[serde(default)]
    pub prompt_cache_warm_until: Option<f64>,
    #[serde(default)]
    pub avg_latency_s: Option<f64>,
    #[serde(default)]
    pub avg_tps: Option<f64>,
    #[serde(default)]
    pub active_subagents: Option<i64>,
    #[serde(default)]
    pub dev_credits_spent_micros: Option<i64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_status: Option<String>,
    #[serde(default)]
    pub plan_gauge: Option<Value>,
    #[serde(default, deserialize_with = "vec_default")]
    pub credits_lines: Vec<String>,
    #[serde(default)]
    pub credits_usage_window: Option<bool>,
    #[serde(default)]
    pub nous_route: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `session.stats`: cumulative counters, context/compressor figures, latency/throughput and the
/// live subagent count. Mirrors `gateway/session_usage.py::usage_stats`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionStats {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    #[serde(default)]
    pub prompt_tokens: i64,
    #[serde(default)]
    pub completion_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub reasoning_tokens: i64,
    #[serde(default)]
    pub api_calls: i64,
    #[serde(default)]
    pub last_prompt_tokens: i64,
    #[serde(default)]
    pub context_tokens: i64,
    #[serde(default)]
    pub context_length: Option<i64>,
    #[serde(default)]
    pub config_context_length: Option<i64>,
    #[serde(default)]
    pub context_source: Option<String>,
    #[serde(default)]
    pub compression_count: i64,
    #[serde(default)]
    pub avg_latency_s: Option<f64>,
    #[serde(default)]
    pub tokens_per_s: Option<f64>,
    #[serde(default)]
    pub last_turn_tokens: i64,
    #[serde(default)]
    pub rate_limit: Option<Value>,
    #[serde(default)]
    pub active_subagents: i64,
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default, deserialize_with = "string_default")]
    pub provider: String,
    #[serde(default)]
    pub fallback_model: Option<String>,
    #[serde(default)]
    pub plan_gauge: Option<Value>,
    #[serde(default)]
    pub prompt_cache_warm_until: Option<f64>,
    #[serde(default)]
    pub prompt_cache_miss: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `session.account_usage`: provider plan lines and Nous balance blocks for the `/usage` view.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionAccountUsage {
    #[serde(default, deserialize_with = "vec_default")]
    pub lines: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub nous_lines: Vec<String>,
    #[serde(default)]
    pub nous_route: bool,
    #[serde(default)]
    pub nous_usage: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ContextCategory {
    #[serde(default, deserialize_with = "string_default")]
    pub color: String,
    #[serde(default, deserialize_with = "string_default")]
    pub id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub label: String,
    #[serde(default)]
    pub tokens: i64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ContextFileSource {
    #[serde(default, deserialize_with = "string_default")]
    pub label: String,
    #[serde(default, deserialize_with = "string_default")]
    pub path: String,
    #[serde(default)]
    pub chars: i64,
    #[serde(default)]
    pub est_tokens: i64,
    #[serde(default)]
    pub loaded: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
}

/// `session.context_breakdown`: cursor-style split of the context window by category plus the
/// per-file context manifest.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ContextBreakdownResult {
    #[serde(default, deserialize_with = "vec_default")]
    pub categories: Vec<ContextCategory>,
    #[serde(default)]
    pub context_max: i64,
    #[serde(default)]
    pub context_percent: i64,
    #[serde(default)]
    pub context_used: i64,
    #[serde(default)]
    pub estimated_total: i64,
    #[serde(default)]
    pub context_estimated: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub context_source: String,
    #[serde(default, deserialize_with = "string_default")]
    pub model: String,
    #[serde(default, deserialize_with = "vec_default")]
    pub context_files: Vec<ContextFileSource>,
    #[serde(default)]
    pub prompt_cache: Option<Value>,
    #[serde(default)]
    pub prompt_cache_miss: Option<Value>,
}

/// `session.workspace.move`: a stored session re-homed to a new workspace directory.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SessionWorkspaceMoveResult {
    #[serde(default, deserialize_with = "string_default")]
    pub cwd: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub git_repo_root: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct RollbackCheckpoint {
    #[serde(default, deserialize_with = "string_default")]
    pub hash: String,
    #[serde(default, deserialize_with = "string_default")]
    pub timestamp: String,
    #[serde(default, deserialize_with = "string_default")]
    pub message: String,
}

/// `rollback.list`: the session cwd's checkpoints and an optional `/undo` hint.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RollbackListResult {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, deserialize_with = "vec_default")]
    pub checkpoints: Vec<RollbackCheckpoint>,
    #[serde(default)]
    pub undo_hint: Option<Value>,
}

/// `rollback.restore`: outcome of restoring the working tree (or one file) to a checkpoint.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RollbackRestoreResult {
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub restored_to: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub restored_files: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub skipped_user_edits: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub skipped_oversize: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub failed_deletes: Vec<String>,
    #[serde(default)]
    pub history_removed: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub debug: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `rollback.diff`: diff between a checkpoint and the working tree.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct RollbackDiffResult {
    #[serde(default, deserialize_with = "string_default")]
    pub stat: String,
    #[serde(default, deserialize_with = "string_default")]
    pub diff: String,
    #[serde(default)]
    pub rendered: Option<String>,
}

/// `rollback.session_diff`: everything changed since the session's earliest retained checkpoint.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RollbackSessionDiffResult {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub success: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub stat: String,
    #[serde(default, deserialize_with = "string_default")]
    pub diff: String,
    #[serde(default)]
    pub diff_lines: i64,
    #[serde(default)]
    pub empty: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// One live delegated child from `subagent.list`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SubagentSnapshot {
    #[serde(default, deserialize_with = "string_default")]
    pub subagent_id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub depth: Option<i64>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub delegation_id: Option<String>,
    #[serde(default)]
    pub task_index: Option<i64>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tool_count: Option<i64>,
    #[serde(default)]
    pub last_tool: Option<String>,
    #[serde(default)]
    pub accepting_steer: Option<bool>,
    #[serde(default)]
    pub child_session_id: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FailedDelegation {
    #[serde(default, deserialize_with = "string_default")]
    pub delegation_id: String,
    #[serde(default)]
    pub task_index: i64,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(default, deserialize_with = "string_default")]
    pub goal: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub dispatched_at: Option<f64>,
    #[serde(default)]
    pub completed_at: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct DelegationOutcome {
    #[serde(default, deserialize_with = "string_default")]
    pub delegation_id: String,
    #[serde(default)]
    pub task_index: i64,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SubagentListResult {
    #[serde(default, deserialize_with = "vec_default")]
    pub subagents: Vec<SubagentSnapshot>,
    #[serde(default, deserialize_with = "vec_default")]
    pub delegations: Vec<FailedDelegation>,
    #[serde(default, deserialize_with = "vec_default")]
    pub outcomes: Vec<DelegationOutcome>,
}

/// `subagent.tail`: last live transcript chunk of one owned child.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SubagentTailResult {
    #[serde(default, deserialize_with = "string_default")]
    pub subagent_id: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SubagentSteerResult {
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(default, deserialize_with = "string_default")]
    pub subagent_id: String,
    #[serde(default, deserialize_with = "string_default")]
    pub text: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SubagentInterruptResult {
    #[serde(default)]
    pub found: bool,
    #[serde(default, deserialize_with = "string_default")]
    pub subagent_id: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SessionControlGoalContract {
    #[serde(default, deserialize_with = "string_default")]
    pub outcome: String,
    #[serde(default, deserialize_with = "string_default")]
    pub verification: String,
    #[serde(default, deserialize_with = "string_default")]
    pub constraints: String,
    #[serde(default, deserialize_with = "string_default")]
    pub boundaries: String,
    #[serde(default, deserialize_with = "string_default")]
    pub stop_when: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SessionControlGoalGate {
    #[serde(default, deserialize_with = "string_default")]
    pub command: String,
    #[serde(default)]
    pub timeout_seconds: i64,
    #[serde(default)]
    pub max_retries: i64,
    #[serde(default)]
    pub attempts: i64,
    #[serde(default)]
    pub last_exit_code: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionControlGoal {
    #[serde(default, deserialize_with = "string_default")]
    pub title: String,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(default)]
    pub turns_used: i64,
    #[serde(default)]
    pub max_turns: i64,
    #[serde(default)]
    pub contract: SessionControlGoalContract,
    #[serde(default, deserialize_with = "vec_default")]
    pub subgoals: Vec<String>,
    #[serde(default, deserialize_with = "vec_default")]
    pub gates: Vec<SessionControlGoalGate>,
    #[serde(default)]
    pub created_at: Option<f64>,
    #[serde(default)]
    pub updated_at: Option<f64>,
    #[serde(default)]
    pub paused_reason: Option<String>,
    #[serde(default)]
    pub last_verdict: Option<String>,
    #[serde(default)]
    pub last_reason: Option<String>,
    #[serde(default)]
    pub wait_barrier: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionControlLoop {
    #[serde(default, deserialize_with = "string_default")]
    pub prompt: String,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(default, deserialize_with = "string_default")]
    pub mode: String,
    #[serde(default)]
    pub interval_seconds: f64,
    #[serde(default)]
    pub current_delay: f64,
    #[serde(default)]
    pub times: i64,
    #[serde(default, deserialize_with = "string_default")]
    pub until: String,
    #[serde(default)]
    pub max_ticks: i64,
    #[serde(default)]
    pub ticks_fired: i64,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub last_fired_at: f64,
    #[serde(default)]
    pub next_due_at: f64,
    #[serde(default)]
    pub awaiting_response: bool,
    #[serde(default)]
    pub deferred_by_goal: bool,
    #[serde(default)]
    pub paused_reason: Option<String>,
    #[serde(default)]
    pub last_stop_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct SessionControlHeartbeat {
    #[serde(default, deserialize_with = "string_default")]
    pub prompt: String,
    #[serde(default, deserialize_with = "string_default")]
    pub status: String,
    #[serde(default)]
    pub interval_seconds: i64,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub last_fired_at: f64,
    #[serde(default)]
    pub fire_count: i64,
}

/// `session.control.read` / `session.control`: allowlisted goal, loop and heartbeat state.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionControlSnapshot {
    #[serde(default)]
    pub goal: Option<SessionControlGoal>,
    #[serde(default, rename = "loop")]
    pub loop_control: Option<SessionControlLoop>,
    #[serde(default)]
    pub heartbeat: Option<SessionControlHeartbeat>,
    #[serde(default, deserialize_with = "string_default")]
    pub revision: String,
    #[serde(default)]
    pub updated_at: f64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct SessionControlDispatch {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub notice: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub display: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionControlReadResult {
    #[serde(default)]
    pub control: SessionControlSnapshot,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionControlResult {
    #[serde(default)]
    pub control: SessionControlSnapshot,
    #[serde(default)]
    pub dispatch: SessionControlDispatch,
    #[serde(default)]
    pub goal_resume: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_fields_and_null_strings_do_not_break_session_rows() {
        let row: SessionRow = serde_json::from_str(
            r#"{"id":"abc","session_id":"ignored-alias","title":null,"preview":null,"source":null,"model":null,"message_count":3,"last_active":10.0,"future_field":{"x":1}}"#,
        )
        .expect("row parses");
        assert_eq!(row.id, "abc");
        assert_eq!(row.gateway_session_id, "ignored-alias");
        assert_eq!(row.key(), "abc");
        assert_eq!(row.title, "");
        assert_eq!(row.display_title(), "Untitled session");
        assert_eq!(row.recency(), 10.0);
    }

    #[test]
    fn sidebar_listing_hides_non_chat_sources_and_archived_rows() {
        let listed = |source: &str, archived: bool| {
            SessionRow {
                source: source.to_owned(),
                archived,
                ..SessionRow::default()
            }
            .is_listed_session()
        };
        for source in ["local", "desktop", "cli", "discord", "telegram", "slack"] {
            assert!(listed(source, false), "{source} should be listed");
        }
        for source in [
            "acp", "cron", "kanban", "oneshot", "subagent", "tool", " KANBAN ",
        ] {
            assert!(!listed(source, false), "{source} should be hidden");
        }
        assert!(!listed("local", true), "archived rows stay hidden");
    }

    #[test]
    fn tree_flattening_deduplicates_and_orders_by_recency() {
        let tree: ProjectsTreeResult = serde_json::from_str(
            r#"{
              "projects": [{
                "id": "p", "label": "Home",
                "previewSessions": [
                  {"id":"old","title":"Old","last_active":1.0},
                  {"id":"new","title":"New","started_at":5.0},
                  {"id":"new","title":"New","last_active":9.0}
                ],
                "repos": [{"id":"r","label":"repo","groups":[{"id":"g","label":"main","sessions":[
                  {"id":"lane","title":"Lane","started_at":3.0},
                  {"id":"","title":"No id"}
                ]}]}]
              }]
            }"#,
        )
        .expect("tree parses");
        let rows = flatten_project_sessions(&tree, 10);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["new", "lane", "old"]);
        assert_eq!(count_tree_sessions(&tree), 3);
    }

    #[test]
    fn model_options_parse_capabilities_and_session_policy_fields() {
        let options: ModelOptionsResult = serde_json::from_str(
            r#"{
              "provider": "opencode-go", "model": "deepseek-v4.1-flash",
              "providers": [{
                "slug": "opencode-go", "name": "OpenCode Go", "authenticated": true,
                "models": ["deepseek-v4.1-flash"],
                "capabilities": {
                  "deepseek-v4.1-flash": {
                    "fast": false, "reasoning": true, "can_disable_reasoning": true,
                    "reasoning_efforts": ["low", "medium", "high"]
                  }
                }
              }]
            }"#,
        )
        .expect("model options parse");
        let caps = options.providers[0]
            .capabilities_for("deepseek-v4.1-flash")
            .expect("capabilities present");
        assert!(caps.reasoning);
        assert!(!caps.fast);
        assert_eq!(caps.can_disable_reasoning, Some(true));
        assert_eq!(
            caps.reasoning_efforts.as_deref(),
            Some(&["low".to_owned(), "medium".to_owned(), "high".to_owned()][..])
        );
        let info: SessionInfoLite = serde_json::from_str(
            r#"{"provider":"anthropic","model":"claude-sonnet-4.5","reasoning_effort":"high",
                "reasoning_effort_wire":"high","fast":true,"service_tier":"priority"}"#,
        )
        .expect("info parses");
        assert_eq!(info.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(info.fast, Some(true));
        assert_eq!(info.service_tier.as_deref(), Some("priority"));
    }

    #[test]
    fn profile_describe_capabilities_and_config_schema_parse_tolerantly() {
        let desc: ProfilesDescribeResult = serde_json::from_str(
            r#"{
              "name": "scout", "description": "Finds sources", "soul": "Be concise.",
              "model": {"provider": "anthropic", "default": "claude-opus-4.1"},
              "skills": [{"name": "browser", "enabled": false}, {"name": "research"}],
              "toolsets": [{"name": "terminal", "label": "Terminal", "description": "Shell",
                            "tool_count": 4, "enabled": true}],
              "toolsets_pinned": true,
              "mcp_servers": [{"name": "github", "enabled": true, "transport": "stdio"}]
            }"#,
        )
        .expect("profile describe parses");
        assert_eq!(desc.description, "Finds sources");
        assert_eq!(desc.skills.len(), 2);
        assert!(!desc.skills[0].enabled);
        assert!(!desc.skills[1].enabled);
        assert_eq!(desc.toolsets[0].label, "Terminal");
        assert_eq!(desc.toolsets[0].tool_count, 4);
        assert!(desc.toolsets_pinned);
        assert_eq!(desc.mcp_servers[0].transport, "stdio");

        let schema: ConfigSchemaResponse = serde_json::from_str(
            r#"{
              "fields": {
                "display.personality": {"type": "select", "description": "Personality",
                                        "options": ["", "concise"], "searchable": false},
                "display.show_reasoning": {"type": "boolean", "options": null},
                "timezone": {"description": "Timezone"},
                "broken": null
              },
              "category_order": ["general", "display"]
            }"#,
        )
        .expect("config schema parses");
        let fields = schema.fields_map();
        assert_eq!(fields.len(), 3, "null field entries are skipped");
        assert_eq!(
            fields["display.personality"].kind.as_deref(),
            Some("select")
        );
        assert_eq!(
            fields["display.personality"].options,
            [
                Value::String(String::new()),
                Value::String("concise".to_owned())
            ]
        );
        assert_eq!(fields["timezone"].kind, None);
        assert_eq!(schema.category_order, ["general", "display"]);
    }

    #[test]
    fn resume_open_requests_keep_approval_and_clarify_params() {
        let snapshot: SessionResumeResult = serde_json::from_value(json!({
            "session_id": "rt-1",
            "prompts": [],
            "open_requests": [
                {
                    "id": "srq-approval",
                    "method": "approval",
                    "params": {
                        "session_id": "rt-1",
                        "request_id": "appr-1",
                        "command": "rm -rf build",
                        "choices": ["once", "deny"]
                    }
                },
                {
                    "id": "srq-clarify",
                    "method": "clarify",
                    "params": {
                        "session_id": "rt-1",
                        "questions": [{"qid": "q0", "question": "Proceed?", "choices": ["yes", "no"]}],
                        "answers": {"q0": "yes"}
                    }
                }
            ]
        }))
        .expect("snapshot with approval/clarify open_requests parses");
        assert!(snapshot.prompts.is_empty());
        assert_eq!(snapshot.open_requests.len(), 2);
        assert_eq!(snapshot.open_requests[0].method, "approval");
        assert_eq!(snapshot.open_requests[0].params["request_id"], "appr-1");
        assert_eq!(snapshot.open_requests[1].method, "clarify");
        assert_eq!(snapshot.open_requests[1].params["answers"]["q0"], "yes");
    }

    #[test]
    fn attached_image_result_keeps_the_staged_path_and_mime() {
        let attached: AttachedImageResult = serde_json::from_str(
            r#"{"attached":true,"name":"upload-1.png","path":"/cache/images/upload-1.png","mime":"image/png","count":1}"#,
        )
        .expect("attached image parses");
        assert!(attached.attached);
        assert_eq!(attached.path.as_deref(), Some("/cache/images/upload-1.png"));
        assert_eq!(attached.mime.as_deref(), Some("image/png"));
    }

    #[test]
    fn approval_parses_rich_prompt_fields_and_gates_choices() {
        let request: ApprovalRequest = serde_json::from_str(
            r#"{
                "kind": "approval",
                "prompt_id": "p1",
                "approval_kind": "schedule",
                "smart_denied": true,
                "why": "Saved rule `rm -rf build` does not match.",
                "command": "<cronjob_manage> (schedule two jobs)",
                "description": "Schedule two jobs",
                "choices": ["once", "session", "always", "deny"],
                "allow_session": false,
                "allow_permanent": false,
                "jobs": [
                    {"index": 1, "name": "Check-in", "summary": "morning"},
                    {"index": 2, "name": "Pack", "summary": "evening"},
                    {"name": "no index"}
                ],
                "edit": {"path": "/tmp/jobs.json", "summary": "Add two jobs"}
            }"#,
        )
        .expect("rich approval parses");
        assert_eq!(request.card_kind(), "schedule");
        assert!(request.is_schedule_kind());
        assert!(request.is_batched_schedule());
        let jobs = request.batched_jobs();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].index, 1);
        assert_eq!(jobs[0].label(), "Check-in");
        assert_eq!(request.offered_choices(), ["once", "deny"]);
        assert_eq!(
            request.edit_summary().as_deref(),
            Some("path: /tmp/jobs.json\nsummary: Add two jobs")
        );
        assert_eq!(request.why, "Saved rule `rm -rf build` does not match.");
        assert_eq!(request.kind.as_deref(), Some("approval"));
    }

    #[test]
    fn approval_allow_flags_hide_only_their_scope_and_batched_jobs_need_two() {
        let mut request: ApprovalRequest = serde_json::from_str(
            r#"{"kind":"access","command":"ls","path":"/srv","choices":["once","session","always","deny"],"allow_permanent":false,"jobs":[{"index":1,"name":"Only"}]}"#,
        )
        .expect("approval parses");
        assert_eq!(request.card_kind(), "access");
        assert_eq!(request.offered_choices(), ["once", "session", "deny"]);
        assert!(!request.is_batched_schedule());
        request.allow_session = Some(false);
        assert_eq!(request.offered_choices(), ["once", "deny"]);
        request.smart_denied = true;
        request.allow_session = Some(true);
        request.allow_permanent = Some(true);
        assert_eq!(request.offered_choices(), ["once", "deny"]);
    }

    #[test]
    fn admission_receipts_and_pending_snapshots_parse() {
        let status: AdmissionStatus = serde_json::from_str(
            r#"{"admission_id":"adm-1","ref":{"session_id":"rt-1","profile_id":"/profiles/alpha"},
                "sequence":4,"status":"unknown","outcome":null,"authority_epoch":2,
                "execution_generation":7,"input_id":"sub-1","text":"queued words",
                "controls":["steer","replace"],"detached_hold":{"first_detected_at":10.0,"check_deadline_at":20.0,"remaining_s":5.5}}"#,
        )
        .expect("pending admission parses");
        assert_eq!(status.admission_id, "adm-1");
        assert_eq!(
            status.session_ref.as_ref().map(|r| r.session_id.as_str()),
            Some("rt-1")
        );
        assert_eq!(status.sequence, Some(4));
        assert_eq!(status.execution_generation, Some(7));
        assert!(status.is_pending());
        assert!(status.supports_control("replace"));
        assert_eq!(status.display_text(), "queued words");
        assert_eq!(
            status.detached_hold.as_ref().map(|h| h.remaining_s),
            Some(5.5)
        );

        let forwarded: AdmissionStatus = serde_json::from_str(
            r#"{"admission_id":"adm-2","status":"queued","user":"from proxy","input_id":"in-2"}"#,
        )
        .expect("forwarded pending row parses");
        assert_eq!(forwarded.text, "");
        assert_eq!(forwarded.display_text(), "from proxy");

        let receipt: PromptReceiptResult = serde_json::from_str(
            r#"{"admission_id":"adm-1","ref":{"session_id":"rt-1"},"sequence":4,"status":"terminal",
                "outcome":"interrupted","authority_epoch":2,"execution_generation":7,
                "steer_evidence":"consumed","result":{"text":"done"},"usage":{"input":12}}"#,
        )
        .expect("receipt parses");
        assert_eq!(receipt.admission.status, "terminal");
        assert_eq!(receipt.admission.outcome.as_deref(), Some("interrupted"));
        assert_eq!(receipt.steer_evidence.as_deref(), Some("consumed"));
        assert_eq!(receipt.admission.cancelled_input_ids, Vec::<String>::new());

        let recheck: PromptRecheckDetachedHoldResult =
            serde_json::from_str(r#"{"status":"alive"}"#).expect("recheck parses");
        assert_eq!(recheck.status, "alive");
    }

    #[test]
    fn prompt_submit_receipt_carries_canonical_admission_and_snapshot_pending() {
        let result: PromptSubmitResult = serde_json::from_str(
            r#"{"admission_id":"adm-3","ref":{"session_id":"rt-1","profile_id":"alpha"},
                "sequence":9,"status":"queued","outcome":null,"authority_epoch":1,
                "execution_generation":4}"#,
        )
        .expect("submit receipt parses");
        assert_eq!(result.execution_generation, Some(4));
        let pending = result
            .queued_admission("queued prompt")
            .expect("canonical pending admission");
        assert_eq!(pending.admission_id, "adm-3");
        assert_eq!(pending.status, "queued");
        assert_eq!(pending.sequence, Some(9));
        assert_eq!(pending.display_text(), "queued prompt");

        let terminal: PromptSubmitResult = serde_json::from_str(
            r#"{"admission_id":"adm-3","status":"terminal","outcome":"completed","ref":{"session_id":"rt-1"}}"#,
        )
        .expect("terminal receipt parses");
        assert!(terminal.queued_admission("x").is_none());

        let legacy: PromptSubmitResult =
            serde_json::from_str(r#"{"queued":true,"user_row_id":12}"#).expect("legacy parses");
        assert_eq!(legacy.queued, Some(true));
        assert!(legacy.queued_admission("x").is_none());

        let snapshot: SessionResumeResult = serde_json::from_str(
            r#"{"session_id":"rt-1","stored_session_id":"stored-1","messages":[],
                "running":true,"execution_generation":7,"last_sequence":11,"replay_epoch":"e1",
                "queue_held":true,"pending":[{"admission_id":"adm-4","status":"queued","text":"later"},
                {"admission_id":"adm-5","status":"unknown","text":"lost","execution_generation":3}]}"#,
        )
        .expect("snapshot pending parses");
        assert_eq!(snapshot.queue_held, Some(true));
        let pending = snapshot.pending.expect("pending present");
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].display_text(), "later");
        assert_eq!(pending[1].execution_generation, Some(3));

        let legacy_snapshot: SessionResumeResult =
            serde_json::from_str(r#"{"session_id":"rt-1","messages":[]}"#)
                .expect("legacy snapshot");
        assert!(legacy_snapshot.pending.is_none());
        let info: SessionInfoLite = serde_json::from_str(
            r#"{"model":"m","pending_submissions":[{"admission_id":"a","status":"queued","user":"u"}],"queue_held":false}"#,
        )
        .expect("info pending parses");
        assert_eq!(info.pending_submissions.as_ref().map(Vec::len), Some(1));
        assert_eq!(info.queue_held, Some(false));
    }

    #[test]
    fn session_usage_context_rollback_models_parse() {
        let usage: SessionUsageResult = serde_json::from_str(
            r#"{"model":"claude","input":10,"output":20,"reasoning":3,"prompt":7,"completion":9,
                "total":30,"calls":2,"compressions":1,"context_used":1200,"context_max":200000,
                "context_percent":1,"context_source":"reported","context_estimated":false,
                "cache_hit_pct":80,"cache_read":50,"cache_write":5,"avg_latency_s":1.5,
                "avg_tps":40.0,"active_subagents":1,"cost_usd":0.25,"cost_status":"estimated",
                "credits_lines":["plan: 80%"],"credits_usage_window":true,"nous_route":true}"#,
        )
        .expect("usage parses");
        assert_eq!(usage.total, 30);
        assert_eq!(usage.context_used, Some(1200));
        assert_eq!(usage.cache_hit_pct, Some(80));
        assert_eq!(usage.cost_usd, Some(0.25));
        assert_eq!(usage.credits_lines, ["plan: 80%"]);
        assert_eq!(usage.nous_route, Some(true));

        let stats: SessionStats = serde_json::from_str(
            r#"{"input_tokens":100,"output_tokens":40,"cache_read_tokens":70,"total_tokens":140,
                "reasoning_tokens":10,"api_calls":3,"last_prompt_tokens":90,"context_tokens":50000,
                "context_length":200000,"context_source":"reported","compression_count":2,
                "avg_latency_s":2.0,"tokens_per_s":30.5,"last_turn_tokens":55,"active_subagents":2,
                "model":"m","provider":"p","rate_limit":{"remaining":3}}"#,
        )
        .expect("stats parse");
        assert_eq!(stats.total_tokens, 140);
        assert_eq!(stats.context_tokens, 50000);
        assert_eq!(stats.active_subagents, 2);
        assert_eq!(stats.avg_latency_s, Some(2.0));

        let account: SessionAccountUsage = serde_json::from_str(
            r#"{"lines":["five_hour: 12%"],"nous_lines":["balance $4"],"nous_route":true}"#,
        )
        .expect("account parse");
        assert_eq!(account.lines, ["five_hour: 12%"]);
        assert_eq!(account.nous_lines, ["balance $4"]);

        let context: ContextBreakdownResult = serde_json::from_str(
            r##"{"categories":[{"color":"#aaa","id":"system","label":"System","tokens":1000},
                {"color":"#bbb","id":"tools","label":"Tools","tokens":500}],
                "context_max":200000,"context_percent":1,"context_used":1500,"estimated_total":1400,
                "context_estimated":true,"context_source":"estimated","model":"m",
                "context_files":[{"label":"AGENTS.md","path":"/repo/AGENTS.md","chars":400,"est_tokens":100,"loaded":true,"status":"loaded"}]}"##,
        )
        .expect("context parses");
        assert_eq!(context.categories.len(), 2);
        assert_eq!(context.categories[0].label, "System");
        assert_eq!(context.context_files[0].path, "/repo/AGENTS.md");
        assert_eq!(context.context_used, 1500);

        let workspace: SessionWorkspaceMoveResult = serde_json::from_str(
            r#"{"cwd":"/repo/app","branch":"feature/x","git_repo_root":"/repo"}"#,
        )
        .expect("workspace move parses");
        assert_eq!(workspace.cwd, "/repo/app");
        assert_eq!(workspace.branch.as_deref(), Some("feature/x"));

        let list: RollbackListResult = serde_json::from_str(
            r#"{"enabled":true,"checkpoints":[{"hash":"abc","timestamp":"2026-01-01T00:00:00Z","message":"checkpoint"}],
                "undo_hint":{"files":["a.rs"],"text":"changed a.rs"}}"#,
        )
        .expect("rollback list parses");
        assert!(list.enabled);
        assert_eq!(list.checkpoints[0].hash, "abc");
        assert!(list.undo_hint.is_some());

        let restore: RollbackRestoreResult = serde_json::from_str(
            r#"{"success":true,"restored_to":"abc","restored_files":["a.rs"],"skipped_user_edits":["b.rs"],"history_removed":2}"#,
        )
        .expect("restore parses");
        assert!(restore.success);
        assert_eq!(restore.history_removed, Some(2));
        let diff: RollbackDiffResult = serde_json::from_str(
            r#"{"stat":"1 file changed","diff":"+x","rendered":"\u001b[32m+x"}"#,
        )
        .expect("diff parses");
        assert_eq!(diff.stat, "1 file changed");
        let session_diff: RollbackSessionDiffResult = serde_json::from_str(
            r#"{"enabled":false,"success":false,"stat":"","diff":"","diff_lines":0,"empty":true}"#,
        )
        .expect("session diff parses");
        assert!(!session_diff.enabled && session_diff.empty);
    }

    #[test]
    fn subagent_and_session_control_models_parse() {
        let list: SubagentListResult = serde_json::from_str(
            r#"{"subagents":[{"subagent_id":"sa-1","goal":"Research","status":"running","task_index":0,
                    "accepting_steer":true,"child_session_id":"child-1","tool_count":4}],
                "delegations":[{"delegation_id":"d1","task_index":1,"status":"failed","goal":"x","error":"boom"}],
                "outcomes":[{"delegation_id":"d1","task_index":0,"status":"completed"}]}"#,
        )
        .expect("subagent list parses");
        assert_eq!(list.subagents[0].subagent_id, "sa-1");
        assert_eq!(list.subagents[0].accepting_steer, Some(true));
        assert_eq!(list.delegations[0].error.as_deref(), Some("boom"));
        assert_eq!(list.outcomes[0].status, "completed");

        let tail: SubagentTailResult = serde_json::from_str(
            r#"{"subagent_id":"sa-1","available":true,"text":"working","truncated":false}"#,
        )
        .expect("tail parses");
        assert!(tail.available && tail.text == "working");
        let steer: SubagentSteerResult =
            serde_json::from_str(r#"{"status":"queued","subagent_id":"sa-1","text":"focus"}"#)
                .expect("steer parses");
        assert_eq!(steer.status, "queued");
        let interrupt: SubagentInterruptResult =
            serde_json::from_str(r#"{"found":true,"subagent_id":"sa-1"}"#)
                .expect("interrupt parses");
        assert!(interrupt.found);

        let read: SessionControlReadResult = serde_json::from_str(
            r#"{"control":{"goal":{"title":"Ship","status":"active","turns_used":1,"max_turns":5,
                    "contract":{"outcome":"done","verification":"tests","constraints":"","boundaries":"","stop_when":""},
                    "subgoals":["a"],"gates":[{"command":"cargo test","timeout_seconds":60,"max_retries":1,"attempts":0}]},
                "loop":{"prompt":"check","status":"active","mode":"interval","interval_seconds":30.0,
                    "current_delay":30.0,"times":2,"until":"done","max_ticks":3,"ticks_fired":1,
                    "created_at":1.0,"last_fired_at":2.0,"next_due_at":3.0,"awaiting_response":false,"deferred_by_goal":false},
                "heartbeat":{"prompt":"ping","status":"paused","interval_seconds":60,"created_at":1.0,"last_fired_at":2.0,"fire_count":1},
                "revision":"rev1","updated_at":5.0}}"#,
        )
        .expect("control read parses");
        let control = read.control;
        assert_eq!(
            control.goal.as_ref().map(|g| g.title.as_str()),
            Some("Ship")
        );
        assert_eq!(
            control.goal.as_ref().map(|g| g.gates[0].command.as_str()),
            Some("cargo test")
        );
        assert_eq!(
            control.loop_control.as_ref().map(|l| l.mode.as_str()),
            Some("interval")
        );
        assert_eq!(control.heartbeat.as_ref().map(|h| h.fire_count), Some(1));
        assert_eq!(control.revision, "rev1");

        let action: SessionControlResult = serde_json::from_str(
            r#"{"control":{"goal":null,"loop":null,"heartbeat":null,"revision":"rev2","updated_at":6.0},
                "dispatch":{"type":"exec","output":"ok","notice":null,"message":null,"display":"ok"},
                "goal_resume":"continue"}"#,
        )
        .expect("control result parses");
        assert_eq!(action.dispatch.kind.as_deref(), Some("exec"));
        assert_eq!(action.goal_resume.as_deref(), Some("continue"));
        assert!(action.control.goal.is_none());
    }

    #[test]
    fn approval_defaults_to_once_and_deny_and_extracts_subject() {
        let request: ApprovalRequest = serde_json::from_str(
            r#"{"session_id":"s","request_id":"r","path":"/tmp/x","kind":"access","access":"read"}"#,
        )
        .expect("approval parses");
        assert_eq!(request.offered_choices(), ["once", "deny"]);
        assert_eq!(request.subject(), "/tmp/x");
        assert_eq!(request.extra["access"], "read");
    }

    #[test]
    fn clarify_prompt_parses_single_question_and_normalizes_it() {
        let prompt: ClarifyPrompt = serde_json::from_str(
            r#"{"kind":"clarify","prompt_id":"c1","execution_generation":7,"question":"Which target?","choices":["staging","prod"],"multi_select":false,"answers":null,"extra_field":1}"#,
        )
        .expect("clarify parses");
        assert!(!prompt.is_batch());
        assert_eq!(prompt.prompt_id, "c1");
        assert_eq!(prompt.execution_generation, Some(7));
        assert_eq!(prompt.answers.len(), 0);
        let questions = prompt.normalized_questions();
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].qid, "c1");
        assert_eq!(questions[0].question, "Which target?");
        assert_eq!(questions[0].choices, ["staging", "prod"]);
        assert!(!questions[0].allows_multiple());
    }

    #[test]
    fn clarify_prompt_parses_batch_questions_answers_and_nulls() {
        let prompt: ClarifyPrompt = serde_json::from_str(
            r#"{"kind":"clarify","prompt_id":"batch-1","execution_generation":9,
                "choices":null,"questions":[
                  {"qid":"q1","question":"Which target?","choices":["staging","prod"],"multi_select":false},
                  {"qid":"q2","question":"Which modes?","choices":["read","write"],"multi_select":true},
                  {"qid":"","question":"Ignored missing qid"}
                ],
                "answers":{"q1":"staging"}}"#,
        )
        .expect("batch clarify parses");
        assert!(prompt.is_batch());
        assert_eq!(
            prompt.answers.get("q1").map(String::as_str),
            Some("staging")
        );
        let questions = prompt.normalized_questions();
        assert_eq!(
            questions.len(),
            3,
            "missing qid gets a deterministic fallback"
        );
        assert_eq!(questions[0].qid, "q1");
        assert!(!questions[0].allows_multiple());
        assert_eq!(questions[1].qid, "q2");
        assert!(questions[1].allows_multiple());
        assert_eq!(questions[2].choices.len(), 0);
        assert!(!questions[2].allows_multiple());
    }

    #[test]
    fn command_catalog_and_completion_results_parse_tolerantly() {
        let catalog: CommandsCatalogResult = serde_json::from_value(json!({
            "pairs": [["/help", "Show help"], ["/skill-x", "Skill"]],
            "categories": [{"name": "Session", "pairs": [["/new", "New chat"], ["/help", "dup"]]}],
            "sub": {"/skills": ["list", "review"]},
            "canon": {"/reset": "/new"},
            "commands": {"/new": {"argument_mode": "text", "slash_exec": true, "desktop": "new"}},
            "skills": {"/skill-x": {"description": "x"}},
            "retired": {"/old": "/new"},
            "warning": "partial",
            "future_field": 1
        }))
        .expect("catalog parses");
        assert_eq!(catalog.canonical_name("/reset"), "/new");
        assert_eq!(catalog.canonical_name("/unknown"), "/unknown");
        assert_eq!(catalog.sub["/skills"], ["list", "review"]);
        let entries = catalog.entries();
        assert_eq!(entries.len(), 3, "category + flat rows are deduped");
        assert_eq!(entries[0].text, "/new");
        assert_eq!(entries[0].group.as_deref(), Some("Session"));
        assert_eq!(entries[0].kind.as_deref(), Some("command"));
        assert_eq!(entries[1].text, "/help");
        assert_eq!(entries[2].text, "/skill-x");
        assert_eq!(entries[2].group, None);

        let slash: CompleteSlashResult = serde_json::from_value(json!({
            "items": [
                {"text": "/help", "display": "Help", "meta": "Show commands", "kind": "command"},
                {"text": "alice", "meta": "personality"}
            ],
            "replace_from": 14
        }))
        .unwrap();
        assert_eq!(slash.replace_from, Some(14));
        assert_eq!(slash.items[0].label(), "Help");
        assert_eq!(slash.items[1].label(), "alice");
        assert_eq!(slash.items[1].kind, None);

        let paths: CompletionItemsResult = serde_json::from_value(json!({
            "items": [{"text": "@file:src/main.rs", "display": "src/main.rs", "meta": "Rust"}]
        }))
        .unwrap();
        assert_eq!(paths.items[0].text, "@file:src/main.rs");

        let exec: SlashExecResult = serde_json::from_value(json!({
            "type": "exec", "output": "done", "warning": "careful", "status": "ok",
            "unknown": 7
        }))
        .unwrap();
        assert_eq!(exec.kind.as_deref(), Some("exec"));
        assert_eq!(exec.output.as_deref(), Some("done"));
        assert_eq!(exec.extra["unknown"], 7);

        let history: PromptHistoryListResult = serde_json::from_value(json!({
            "entries": ["first prompt", "second"]
        }))
        .unwrap();
        assert_eq!(history.entries.len(), 2);
        let history = PromptHistoryAddResult::default();
        assert!(!history.ok && !history.remembered);
        let added: PromptHistoryAddResult = serde_json::from_value(json!({
            "ok": true, "remembered": true, "future_field": {"ignored": 1}
        }))
        .unwrap();
        assert!(added.ok && added.remembered);
        let dropped: PromptHistoryAddResult = serde_json::from_value(json!({
            "ok": true, "remembered": false
        }))
        .unwrap();
        assert!(dropped.ok && !dropped.remembered);
        let minimal: PromptHistoryAddResult = serde_json::from_value(json!({})).unwrap();
        assert!(!minimal.ok && !minimal.remembered);
    }

    #[test]
    fn session_search_export_info_active_and_transcript_parse() {
        let search: SessionSearchResult = serde_json::from_value(json!({
            "results": [
                {"id": "s1", "title": "Deploy notes", "snippet": "rollback", "source": "cli", "last_active": 12.0},
                {"session_id": "s2", "preview": "preview text", "profile": "worker", "unknown": 1}
            ]
        }))
        .unwrap();
        assert_eq!(search.results.len(), 2);
        assert_eq!(search.results[0].session_id(), "s1");
        assert_eq!(search.results[0].title_or_id(), "Deploy notes");
        assert_eq!(search.results[1].session_id(), "s2");
        assert_eq!(search.results[1].title_or_id(), "preview text");
        assert_eq!(search.results[1].extra["unknown"], 1);

        let export: SessionExportResult = serde_json::from_value(json!({
            "format": "markdown", "filename": "session-s1.md", "content": "# Chat"
        }))
        .unwrap();
        assert_eq!(export.filename, "session-s1.md");
        assert_eq!(export.content, "# Chat");

        let info: SessionInfoResult = serde_json::from_value(json!({
            "session_id": "s1", "provider": "anthropic", "model": "claude", "fast": true,
            "running": false, "revision": 4, "execution_generation": 2,
            "usage": {"input_tokens": 5}, "extra_field": 1
        }))
        .unwrap();
        assert_eq!(info.id, "s1");
        assert_eq!(info.info_lite().unwrap().model.as_deref(), Some("claude"));
        assert_eq!(info.extra["extra_field"], 1);

        let active: SessionActiveListResult = serde_json::from_value(json!({
            "sessions": [{"id": "s1", "current": true, "status": "working", "message_count": 3}]
        }))
        .unwrap();
        assert!(active.sessions[0].current);
        assert_eq!(active.sessions[0].status, "working");

        let detach: SessionDetachResult = serde_json::from_value(json!({
            "session_id": "s1", "subscription_id": "sub-1", "detached": true
        }))
        .unwrap();
        assert!(detach.detached);

        let transcript: StoredTranscriptResult = serde_json::from_value(json!({
            "session_id": "s1",
            "rows": [
                {"row_kind": "message", "role": "user", "text": "Hello", "row_id": 3},
                {"row_kind": "message", "role": "assistant", "content": [{"type": "text", "text": "World"}]},
                {"row_kind": "compaction", "role": "system", "text": "summary"}
            ],
            "next_cursor": "c2",
            "reset": false,
            "available": true
        }))
        .unwrap();
        assert_eq!(transcript.rows.len(), 3);
        assert_eq!(transcript.rows[0].row_id, Some(3));
        assert_eq!(transcript.rows[1].display_text(), "World");
        assert_eq!(transcript.rows[2].row_kind, "compaction");
        assert_eq!(transcript.next_cursor.as_deref(), Some("c2"));
    }
}

#[cfg(test)]
mod project_filter_tests {
    use super::*;
    use serde_json::json;

    fn tree() -> ProjectsTreeResult {
        serde_json::from_value(json!({"projects": [
            {"id": "p1", "label": "Alpha", "previewSessions": [{"id": "s1"}],
             "shelfSessions": [{"id": "s2"}],
             "repos": [{"id": "r", "groups": [{"id": "g", "sessions": [{"id": "s2"}, {"id": "s3"}]}]}]},
            {"id": "p2", "label": "", "previewSessions": [{"id": "s9"}]},
            {"id": "", "label": "no id"}
        ]}))
        .expect("tree")
    }

    #[test]
    fn project_filter_ids_count_each_session_once_and_stay_in_their_project() {
        let tree = tree();
        let alpha: Vec<String> = project_session_ids(&tree, "p1").into_iter().collect();
        assert_eq!(alpha, ["s1", "s2", "s3"]);
        assert_eq!(
            project_session_ids(&tree, "p2")
                .into_iter()
                .collect::<Vec<_>>(),
            ["s9"]
        );
        assert!(project_session_ids(&tree, "missing").is_empty());
    }

    #[test]
    fn project_choices_skip_projects_without_an_id_and_fall_back_to_the_id_label() {
        let choices = project_choices(&tree());
        assert_eq!(choices.len(), 2);
        assert_eq!(
            choices[0],
            ProjectChoice {
                id: "p1".into(),
                label: "Alpha".into(),
                sessions: 3
            }
        );
        assert_eq!(choices[1].label, "p2");
    }
}

#[cfg(test)]
mod transcript_page_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transcript_page_reads_the_list_envelope_and_its_cursor() {
        let page: SessionMessagesResult = serde_json::from_value(json!({
            "object": "list",
            "session_id": "s-1",
            "data": [{"role": "assistant", "content": "hi"}],
            "pagination": {"has_more": true, "next_cursor": "abc%3D"}
        }))
        .expect("envelope page");
        assert_eq!(page.messages.len(), 1);
        assert_eq!(
            page.pagination,
            Some(TranscriptPagination {
                has_more: true,
                next_cursor: Some("abc%3D".to_owned()),
            })
        );

        // The older `messages` key and pages without paging metadata still parse.
        let plain: SessionMessagesResult =
            serde_json::from_value(json!({"messages": [{"role": "user", "text": "q"}]}))
                .expect("plain page");
        assert_eq!(plain.messages.len(), 1);
        assert!(plain.pagination.is_none());
    }
}
