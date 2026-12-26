//! Gateway-owned group chat (`groups.*`) protocol surface.
//!
//! The gateway owns a group room's identity, monotonic event log, roster and driver. Every request
//! in this module is profile-scoped (`params.profile`) and matches the gateway's `_FIELDS`
//! allowlist: unknown keys are refused with `4001 invalid_params`. Optional fields are omitted
//! instead of being sent as `null`.
//!
//! The module is deliberately UI-free: parameter builders, tolerant response DTOs, structured
//! refusal decoding, `groups.changed` notification parsing/routing and idempotent event helpers.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

use crate::error::ProtocolError;

pub const GROUPS_CAPABILITIES: &str = "groups.capabilities";
pub const GROUPS_LIST: &str = "groups.list";
pub const GROUPS_STATE: &str = "groups.state";
pub const GROUPS_LOG: &str = "groups.log";
pub const GROUPS_CREATE: &str = "groups.create";
pub const GROUPS_RENAME: &str = "groups.rename";
pub const GROUPS_MEMBERS_UPDATE: &str = "groups.members.update";
pub const GROUPS_CONTEXT: &str = "groups.context";
pub const GROUPS_DISBAND: &str = "groups.disband";
pub const GROUPS_SEND: &str = "groups.send";
pub const GROUPS_STOP: &str = "groups.stop";
pub const GROUPS_CONTINUE: &str = "groups.continue";
pub const GROUPS_RETRY: &str = "groups.retry";
pub const GROUPS_DISCARD: &str = "groups.discard";
pub const GROUPS_APPROVE: &str = "groups.approve";
pub const GROUPS_ATTACHMENT_UPLOAD: &str = "groups.attachment.upload";
pub const GROUPS_ATTACHMENT_DOWNLOAD: &str = "groups.attachment.download";

/// Client-side limits matching the gateway's hosted room attachment rules.
pub const GROUP_ATTACHMENT_MAX_BYTES: usize = 15_000_000;
pub const GROUP_ATTACHMENTS_PER_MESSAGE_MAX: usize = 8;
pub const GROUP_MESSAGE_ATTACHMENTS_MAX_BYTES: usize = 25_000_000;
pub const GROUP_ATTACHMENT_NAME_MAX_CHARS: usize = 255;
pub const GROUP_ATTACHMENT_MIME_MAX_CHARS: usize = 127;
pub const GROUPS_PEER_REGISTER: &str = "groups.peer.register";
pub const GROUPS_PEER_INVITE: &str = "groups.peer.invite";
pub const GROUPS_PEER_REVOKE: &str = "groups.peer.revoke";

/// The `groups.*` methods owned by the gateway's canonical group surface (excluding
/// replication/promotion methods).
pub const GROUP_METHODS: &[&str] = &[
    GROUPS_CAPABILITIES,
    GROUPS_LIST,
    GROUPS_STATE,
    GROUPS_LOG,
    GROUPS_CREATE,
    GROUPS_RENAME,
    GROUPS_MEMBERS_UPDATE,
    GROUPS_CONTEXT,
    GROUPS_DISBAND,
    GROUPS_SEND,
    GROUPS_STOP,
    GROUPS_CONTINUE,
    GROUPS_RETRY,
    GROUPS_DISCARD,
    GROUPS_APPROVE,
    GROUPS_ATTACHMENT_UPLOAD,
    GROUPS_ATTACHMENT_DOWNLOAD,
    GROUPS_PEER_REGISTER,
    GROUPS_PEER_INVITE,
    GROUPS_PEER_REVOKE,
];

/// Error returned when a caller tries to scope group parameters to one profile while the
/// parameters already name another profile. The message intentionally carries no raw payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupProfileMismatch;

impl fmt::Display for GroupProfileMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("group request profile does not match the active profile")
    }
}

impl std::error::Error for GroupProfileMismatch {}

/// Apply the active profile to one group request. Existing `profile` values are never silently
/// overwritten: a conflicting profile is a programmer error surfaced as
/// [`GroupProfileMismatch`]. The active profile is always inserted (trimmed); non-object params
/// are rejected too.
pub fn apply_group_profile(
    params: Value,
    active_profile: &str,
) -> Result<Value, GroupProfileMismatch> {
    let mut params = match params {
        Value::Object(object) => object,
        _ => return Err(GroupProfileMismatch),
    };
    let active = active_profile.trim();
    if active.is_empty() {
        return Err(GroupProfileMismatch);
    }
    if let Some(existing) = params.get("profile") {
        match existing {
            Value::Null => {}
            Value::String(profile) if profile.trim() == active => {}
            _ => return Err(GroupProfileMismatch),
        }
    }
    params.insert("profile".to_owned(), json!(active));
    Ok(Value::Object(params))
}

/// Validate that a room's own profile agrees with the active profile before building a request.
pub fn validate_group_room_profile(
    active_profile: &str,
    room_profile: &str,
) -> Result<(), GroupProfileMismatch> {
    let active = active_profile.trim();
    let room = room_profile.trim();
    if active.is_empty() || room.is_empty() || active != room {
        return Err(GroupProfileMismatch);
    }
    Ok(())
}

fn group_params(profile: &str) -> Map<String, Value> {
    let mut params = Map::new();
    params.insert("profile".to_owned(), json!(profile.trim()));
    params
}

fn put_opt_str(params: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        params.insert(key.to_owned(), json!(value));
    }
}

fn put_opt_i64(params: &mut Map<String, Value>, key: &str, value: Option<i64>) {
    if let Some(value) = value {
        params.insert(key.to_owned(), json!(value));
    }
}

fn put_opt_f64(params: &mut Map<String, Value>, key: &str, value: Option<f64>) {
    if let Some(value) = value {
        params.insert(key.to_owned(), json!(value));
    }
}

fn put_opt_bool(params: &mut Map<String, Value>, key: &str, value: bool) {
    if value {
        params.insert(key.to_owned(), json!(true));
    }
}

/// One proposed/current room member submitted to `groups.create` or `groups.members.update`.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupRoomMemberInput {
    pub member_id: String,
    pub profile: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub target: Option<Value>,
}

impl GroupRoomMemberInput {
    pub fn local(
        member_id: impl Into<String>,
        profile: impl Into<String>,
        handle: impl Into<String>,
        target: Value,
    ) -> Self {
        Self {
            member_id: member_id.into(),
            profile: profile.into(),
            handle: handle.into(),
            display_name: None,
            target: (!target.is_null()).then_some(target),
        }
    }

    pub fn with_display_name(mut self, display_name: impl Into<String>) -> Self {
        self.display_name = Some(display_name.into());
        self
    }

    fn to_wire(&self) -> Value {
        let mut member = Map::new();
        member.insert("member_id".to_owned(), json!(self.member_id));
        member.insert("profile".to_owned(), json!(self.profile));
        member.insert("handle".to_owned(), json!(self.handle));
        put_opt_str(&mut member, "display_name", self.display_name.as_deref());
        if let Some(target) = &self.target
            && !target.is_null()
        {
            member.insert("target".to_owned(), target.clone());
        }
        Value::Object(member)
    }
}

fn member_values(members: &[GroupRoomMemberInput]) -> Vec<Value> {
    members.iter().map(GroupRoomMemberInput::to_wire).collect()
}

/// Input for one local member when building a new room roster. `member_id` and `profile` are
/// always the local profile name; `handle` defaults to the profile when omitted/blank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGroupMemberSeed {
    pub profile: String,
    pub handle: String,
    pub display_name: Option<String>,
}

/// Why a local room roster is invalid. Display text is safe to show to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupRosterError {
    TooFew,
    TooMany,
    EmptyProfile,
    ReservedHandle(String),
    DuplicateMemberId(String),
    DuplicateHandle(String),
    DuplicateProfile(String),
}

impl fmt::Display for GroupRosterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFew => f.write_str("Select at least 2 bots for a group chat."),
            Self::TooMany => f.write_str("Select at most 6 bots for a group chat."),
            Self::EmptyProfile => f.write_str("A selected bot has no profile name."),
            Self::ReservedHandle(handle) => {
                write!(
                    f,
                    "The handle `{handle}` is reserved; choose another bot name."
                )
            }
            Self::DuplicateMemberId(id) => {
                write!(
                    f,
                    "The member id `{id}` is duplicated; choose different bots."
                )
            }
            Self::DuplicateHandle(handle) => {
                write!(
                    f,
                    "The handle `{handle}` is duplicated; choose different bots."
                )
            }
            Self::DuplicateProfile(profile) => {
                write!(f, "The profile `{profile}` is selected more than once.")
            }
        }
    }
}

impl std::error::Error for GroupRosterError {}

/// Build and validate the local members of a new gateway-owned group chat (the equivalent of
/// `canonicalGroupRoster` for bots on this connection): 2–6 members, unique `member_id`, `profile`
/// and `handle` case-insensitively, reserved `@all`/`@everyone` handles rejected, and every member
/// pinned to `{kind: "local", profile}`.
pub fn build_local_group_roster(
    members: &[LocalGroupMemberSeed],
) -> Result<Vec<GroupRoomMemberInput>, GroupRosterError> {
    if members.len() < 2 {
        return Err(GroupRosterError::TooFew);
    }
    if members.len() > 6 {
        return Err(GroupRosterError::TooMany);
    }
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_handles = std::collections::HashSet::new();
    let mut seen_profiles = std::collections::HashSet::new();
    let mut roster = Vec::with_capacity(members.len());
    for seed in members {
        let profile = seed.profile.trim();
        if profile.is_empty() {
            return Err(GroupRosterError::EmptyProfile);
        }
        let mut handle = seed.handle.trim().to_owned();
        if handle.is_empty() {
            handle = profile.to_owned();
        }
        let reserved_candidate = handle.trim_start_matches('@').to_ascii_lowercase();
        if matches!(reserved_candidate.as_str(), "all" | "everyone") {
            return Err(GroupRosterError::ReservedHandle(handle));
        }
        let id_key = profile.to_ascii_lowercase();
        let handle_key = handle.to_ascii_lowercase();
        let profile_key = profile.to_ascii_lowercase();
        if !seen_ids.insert(id_key) {
            return Err(GroupRosterError::DuplicateMemberId(profile.to_owned()));
        }
        if !seen_handles.insert(handle_key) {
            return Err(GroupRosterError::DuplicateHandle(handle));
        }
        if !seen_profiles.insert(profile_key) {
            return Err(GroupRosterError::DuplicateProfile(profile.to_owned()));
        }
        let display_name = seed
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        let mut member = GroupRoomMemberInput::local(
            profile.to_owned(),
            profile.to_owned(),
            handle,
            json!({"kind": "local", "profile": profile}),
        );
        member.display_name = display_name;
        roster.push(member);
    }
    Ok(roster)
}

/// Routing mode stored in room context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GroupRouting {
    Auto,
    #[default]
    Everyone,
    Lead,
    /// A newer gateway mode this client does not know yet. It is accepted in responses and omitted
    /// when building a request.
    Unknown,
}

impl GroupRouting {
    pub fn from_wire(value: &str) -> Self {
        match value {
            "auto" => Self::Auto,
            "everyone" => Self::Everyone,
            "lead" => Self::Lead,
            _ => Self::Unknown,
        }
    }

    pub fn as_wire(self) -> Option<&'static str> {
        match self {
            Self::Auto => Some("auto"),
            Self::Everyone => Some("everyone"),
            Self::Lead => Some("lead"),
            Self::Unknown => None,
        }
    }
}

impl Serialize for GroupRouting {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire().unwrap_or("unknown"))
    }
}

impl<'de> Deserialize<'de> for GroupRouting {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&value))
    }
}

/// Approval choices accepted by the canonical `groups.approve` method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupApprovalChoice {
    Once,
    Deny,
}

impl GroupApprovalChoice {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Deny => "deny",
        }
    }
}

impl Serialize for GroupApprovalChoice {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire())
    }
}

/// `groups.capabilities` parameters (the active profile is required, not optional).
pub fn groups_capabilities_params(profile: &str) -> Value {
    Value::Object(group_params(profile))
}

/// `groups.list` parameters. `include_disbanded` is omitted when false (the gateway default).
pub fn groups_list_params(
    profile: &str,
    limit: Option<i64>,
    offset: Option<i64>,
    include_disbanded: bool,
) -> Value {
    let mut params = group_params(profile);
    put_opt_i64(&mut params, "limit", limit);
    put_opt_i64(&mut params, "offset", offset);
    put_opt_bool(&mut params, "include_disbanded", include_disbanded);
    Value::Object(params)
}

/// `groups.state` parameters.
pub fn groups_state_params(profile: &str, room_id: &str, include_disbanded: bool) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    put_opt_bool(&mut params, "include_disbanded", include_disbanded);
    Value::Object(params)
}

/// `groups.log` delta-page parameters.
pub fn groups_log_params(
    profile: &str,
    room_id: &str,
    since_seq: Option<i64>,
    limit: Option<i64>,
    include_disbanded: bool,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    put_opt_i64(&mut params, "since_seq", since_seq);
    put_opt_i64(&mut params, "limit", limit);
    put_opt_bool(&mut params, "include_disbanded", include_disbanded);
    Value::Object(params)
}

/// `groups.create` parameters. `room_id` is the idempotency key: resend the same room id after an
/// uncertain create reply instead of minting a second group.
pub fn groups_create_params(
    profile: &str,
    room_id: &str,
    name: &str,
    members: &[GroupRoomMemberInput],
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("name".to_owned(), json!(name));
    params.insert("members".to_owned(), json!(member_values(members)));
    Value::Object(params)
}

/// `groups.rename` parameters.
pub fn groups_rename_params(profile: &str, room_id: &str, event_id: &str, name: &str) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("event_id".to_owned(), json!(event_id));
    params.insert("name".to_owned(), json!(name));
    Value::Object(params)
}

/// `groups.members.update` parameters fenced on the room revision.
pub fn groups_members_update_params(
    profile: &str,
    room_id: &str,
    event_id: &str,
    expected_revision: i64,
    members: &[GroupRoomMemberInput],
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("event_id".to_owned(), json!(event_id));
    params.insert("expected_revision".to_owned(), json!(expected_revision));
    params.insert("members".to_owned(), json!(member_values(members)));
    Value::Object(params)
}

/// `groups.context` parameters. `purpose` and `notes` are always sent (empty strings clear them);
/// optional routing/lead fields are omitted when `None`.
pub fn groups_context_params(
    profile: &str,
    room_id: &str,
    event_id: &str,
    purpose: &str,
    notes: &str,
    routing: Option<GroupRouting>,
    lead_member_id: Option<&str>,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("event_id".to_owned(), json!(event_id));
    params.insert("purpose".to_owned(), json!(purpose));
    params.insert("notes".to_owned(), json!(notes));
    if let Some(routing) = routing.and_then(GroupRouting::as_wire) {
        params.insert("routing".to_owned(), json!(routing));
    }
    put_opt_str(&mut params, "lead_member_id", lead_member_id);
    Value::Object(params)
}

/// `groups.disband` parameters.
pub fn groups_disband_params(profile: &str, room_id: &str, cancel_id: Option<&str>) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    put_opt_str(&mut params, "cancel_id", cancel_id);
    Value::Object(params)
}

/// `groups.send` parameters. `event_id` is the client event id: a retry of an uncertain send must
/// pass the same id so the gateway deduplicates it instead of posting the message twice.
pub fn groups_send_params(profile: &str, room_id: &str, event_id: &str, payload: Value) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("event_id".to_owned(), json!(event_id));
    params.insert("payload".to_owned(), payload);
    Value::Object(params)
}

/// Only a receipt naming this exact `event_id` with `accepted !== false` confirms delivery.
/// A timeout/unknown refusal is never proof that nothing was published.
pub fn group_send_receipt_confirms(event_id: &str, receipt: &GroupSendResult) -> bool {
    !event_id.trim().is_empty()
        && receipt.client_event_id.as_deref() == Some(event_id)
        && receipt.accepted
}

/// Parse one `groups.send` success result and require the matching receipt fields.
pub fn group_send_result_confirms(event_id: &str, value: &Value) -> bool {
    serde_json::from_value::<GroupSendResult>(value.clone())
        .is_ok_and(|receipt| group_send_receipt_confirms(event_id, &receipt))
}

/// True only when the refusal explicitly carries `error.data.admitted === false`.
pub fn group_send_error_admitted_nothing(error: &ProtocolError) -> bool {
    decode_group_error(error).admitted_nothing()
}

/// True when a request provably published nothing: `admitted: false` or it never left the
/// client (closed/stopped transport before dispatch). Timeouts and undecorated refusals stay
/// uncertain and keep the intent for an idempotent retry.
pub fn group_send_error_proves_nothing_published(error: &ProtocolError) -> bool {
    group_send_error_admitted_nothing(error) || matches!(error, ProtocolError::Disconnected(_))
}

/// `groups.stop` parameters. Keep one `cancel_id` per stop intent until the gateway answers.
pub fn groups_stop_params(profile: &str, room_id: &str, cancel_id: Option<&str>) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    put_opt_str(&mut params, "cancel_id", cancel_id);
    Value::Object(params)
}

/// `groups.continue` parameters.
pub fn groups_continue_params(profile: &str, room_id: &str, discussion_event_id: &str) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("discussion_event_id".to_owned(), json!(discussion_event_id));
    Value::Object(params)
}

/// `groups.retry` parameters naming the exact deferred/failed attempt.
pub fn groups_retry_params(
    profile: &str,
    room_id: &str,
    member_id: &str,
    task_id: &str,
    execution_generation: i64,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("member_id".to_owned(), json!(member_id));
    params.insert("task_id".to_owned(), json!(task_id));
    params.insert(
        "execution_generation".to_owned(),
        json!(execution_generation),
    );
    Value::Object(params)
}

/// `groups.discard` parameters naming the exact indeterminate attempt.
pub fn groups_discard_params(
    profile: &str,
    room_id: &str,
    member_id: &str,
    task_id: &str,
    execution_generation: i64,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("member_id".to_owned(), json!(member_id));
    params.insert("task_id".to_owned(), json!(task_id));
    params.insert(
        "execution_generation".to_owned(),
        json!(execution_generation),
    );
    Value::Object(params)
}

/// `groups.approve` parameters for an exact pending approval.
pub fn groups_approve_params(
    profile: &str,
    room_id: &str,
    member_id: &str,
    task_id: &str,
    execution_generation: i64,
    choice: GroupApprovalChoice,
    request_id: &str,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("member_id".to_owned(), json!(member_id));
    params.insert("task_id".to_owned(), json!(task_id));
    params.insert(
        "execution_generation".to_owned(),
        json!(execution_generation),
    );
    params.insert("choice".to_owned(), json!(choice.as_wire()));
    params.insert("request_id".to_owned(), json!(request_id));
    Value::Object(params)
}

/// `groups.attachment.upload` parameters.
#[allow(clippy::too_many_arguments)]
pub fn groups_attachment_upload_params(
    profile: &str,
    room_id: &str,
    upload_id: &str,
    kind: &str,
    name: &str,
    mime: &str,
    data_base64: &str,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("upload_id".to_owned(), json!(upload_id));
    params.insert("kind".to_owned(), json!(kind));
    params.insert("name".to_owned(), json!(name));
    params.insert("mime".to_owned(), json!(mime));
    params.insert("data_base64".to_owned(), json!(data_base64));
    Value::Object(params)
}

/// `groups.attachment.download` parameters.
pub fn groups_attachment_download_params(
    profile: &str,
    room_id: &str,
    event_id: &str,
    attachment_id: &str,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("event_id".to_owned(), json!(event_id));
    params.insert("attachment_id".to_owned(), json!(attachment_id));
    Value::Object(params)
}

/// `groups.peer.register` parameters.
#[allow(clippy::too_many_arguments)]
pub fn groups_peer_register_params(
    profile: &str,
    room_id: &str,
    member_id: &str,
    target_url: &str,
    target_profile: &str,
    grant: &str,
    catalog: Value,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("member_id".to_owned(), json!(member_id));
    params.insert("target_url".to_owned(), json!(target_url));
    params.insert("target_profile".to_owned(), json!(target_profile));
    params.insert("grant".to_owned(), json!(grant));
    params.insert("catalog".to_owned(), catalog);
    Value::Object(params)
}

/// `groups.peer.invite` parameters. Optional TTL fields are omitted when `None` (the owner's
/// defaults apply); `status_ttl_seconds` is only sent when the lender advertises it.
#[allow(clippy::too_many_arguments)]
pub fn groups_peer_invite_params(
    profile: &str,
    room_id: &str,
    home_install_id: &str,
    authority_gateway_id: &str,
    authority_epoch: i64,
    member_id: &str,
    ttl_seconds: Option<f64>,
    status_ttl_seconds: Option<f64>,
) -> Value {
    let mut params = group_params(profile);
    params.insert("room_id".to_owned(), json!(room_id));
    params.insert("home_install_id".to_owned(), json!(home_install_id));
    params.insert(
        "authority_gateway_id".to_owned(),
        json!(authority_gateway_id),
    );
    params.insert("authority_epoch".to_owned(), json!(authority_epoch));
    params.insert("member_id".to_owned(), json!(member_id));
    put_opt_f64(&mut params, "ttl_seconds", ttl_seconds);
    put_opt_f64(&mut params, "status_ttl_seconds", status_ttl_seconds);
    Value::Object(params)
}

/// `groups.peer.revoke` parameters.
pub fn groups_peer_revoke_params(profile: &str, grant: &str) -> Value {
    let mut params = group_params(profile);
    params.insert("grant".to_owned(), json!(grant));
    Value::Object(params)
}

/// A room route: one connection plus one profile. Capabilities, room lists and logs are isolated
/// per route; a reply from another connection/profile must never publish into this route.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GroupRoute {
    pub connection_id: String,
    pub profile: String,
}

impl GroupRoute {
    pub fn new(connection_id: impl Into<String>, profile: impl Into<String>) -> Self {
        Self {
            connection_id: connection_id.into(),
            profile: profile.into(),
        }
    }

    pub fn scoped_params(&self, params: Value) -> Result<Value, GroupProfileMismatch> {
        apply_group_profile(params, &self.profile)
    }
}

/// `groups.changed` notification payload. Missing/`null` `room_ids` means a process-wide change
/// (every open room re-reads); otherwise only the named rooms changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupsChanged {
    pub room_ids: Option<Vec<String>>,
    pub broadcast_id: Option<String>,
}

impl GroupsChanged {
    pub fn from_value(value: &Value) -> Result<Self, serde_json::Error> {
        serde_json::from_value(value.clone())
    }

    /// True when no room list was supplied and every open room must re-read.
    pub fn is_process_wide(&self) -> bool {
        self.room_ids.is_none()
    }

    pub fn touches_room(&self, room_id: &str) -> bool {
        match &self.room_ids {
            None => true,
            Some(rooms) => rooms.iter().any(|room| room == room_id),
        }
    }
}

/// A parsed `groups.changed` notification attributed to the route that delivered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedGroupsChanged {
    pub route: GroupRoute,
    pub change: GroupsChanged,
}

/// Routes `groups.changed` payloads by `(connection_id, profile)` and drops duplicate copies of
/// one `broadcast_id` on the same route. The same broadcast id on another route is kept because it
/// belongs to another connection/profile.
#[derive(Debug, Clone)]
pub struct GroupsChangedRouter {
    seen: HashMap<GroupRoute, VecDeque<String>>,
    limit_per_route: usize,
}

impl Default for GroupsChangedRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl GroupsChangedRouter {
    pub const DEFAULT_LIMIT_PER_ROUTE: usize = 128;

    pub fn new() -> Self {
        Self::with_limit(Self::DEFAULT_LIMIT_PER_ROUTE)
    }

    pub fn with_limit(limit_per_route: usize) -> Self {
        Self {
            seen: HashMap::new(),
            limit_per_route: limit_per_route.max(1),
        }
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }

    pub fn clear_route(&mut self, route: &GroupRoute) {
        self.seen.remove(route);
    }

    /// Parse a notification payload from a route and return it unless it is a duplicate.
    pub fn route_payload(
        &mut self,
        route: GroupRoute,
        payload: &Value,
    ) -> Result<Option<RoutedGroupsChanged>, serde_json::Error> {
        let change = GroupsChanged::from_value(payload)?;
        Ok(self.route_change(route, change))
    }

    /// Route an already parsed notification, deduplicating by `broadcast_id` on the route.
    pub fn route_change(
        &mut self,
        route: GroupRoute,
        change: GroupsChanged,
    ) -> Option<RoutedGroupsChanged> {
        if let Some(broadcast_id) = change
            .broadcast_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let seen = self.seen.entry(route.clone()).or_default();
            if seen.iter().any(|id| id == broadcast_id) {
                return None;
            }
            if seen.len() >= self.limit_per_route
                && let Some(evicted) = seen.pop_front()
            {
                let _ = evicted;
            }
            seen.push_back(broadcast_id.to_owned());
        }
        Some(RoutedGroupsChanged { route, change })
    }
}

// ── Capability classification and method gate ────────────────────────────────────────────────

/// Why a gateway's group chat surface cannot be used by this client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupUnavailableReason {
    /// The capabilities answer did not match the declared shape (or an RPC refusal carried no
    /// usable surface).
    InvalidShape,
    /// A recognised group surface whose process-owned driver is not running / updated.
    DriverUnavailable,
    /// The gateway predates the `groups.*` surface (`-32601`) or is a legacy Desktop-driven build.
    GatewayTooOld,
    /// The gateway could not be reached (timeout, closed socket or transport failure).
    Unreachable,
}

/// Result of classifying a `groups.capabilities` answer (the pure equivalent of Desktop's
/// `groupExecutionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupExecutionMode {
    /// `driver === true` with valid optional `features`/`methods` arrays.
    Gateway,
    /// `driver === false`, `persistent_process === false` and no room-ownership fields: a legacy
    /// Desktop-driven gateway. Rune never falls back to Desktop-driven group chat.
    Legacy,
    /// Missing/invalid shape, a stopped driver, an old gateway or a transport error. The reason
    /// tells the UI what to say and whether Retry can help.
    Unavailable(GroupUnavailableReason),
}

fn capability_string_list(
    object: &Map<String, Value>,
    key: &str,
) -> Result<Option<Vec<String>>, ()> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(());
                };
                out.push(text.to_owned());
            }
            Ok(Some(out))
        }
        Some(_) => Err(()),
    }
}

/// Classify one raw `groups.capabilities` result value.
pub fn classify_group_capabilities(value: &Value) -> GroupExecutionMode {
    let Some(object) = value.as_object() else {
        return GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape);
    };
    let features = match capability_string_list(object, "features") {
        Ok(items) => items.unwrap_or_default(),
        Err(()) => return GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
    };
    let methods = match capability_string_list(object, "methods") {
        Ok(items) => items.unwrap_or_default(),
        Err(()) => return GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
    };
    match object.get("driver") {
        Some(Value::Bool(true)) => GroupExecutionMode::Gateway,
        Some(Value::Bool(false)) => {
            let persistent = match object.get("persistent_process") {
                Some(Value::Bool(value)) => *value,
                _ => return GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
            };
            if persistent {
                return GroupExecutionMode::Unavailable(GroupUnavailableReason::DriverUnavailable);
            }
            let owns_rooms = object.contains_key("protocol_version")
                || object.contains_key("authority_gateway_id")
                || methods.iter().any(|method| method == GROUPS_CREATE)
                || features
                    .iter()
                    .any(|feature| feature == "canonical_session_owner");
            if owns_rooms {
                GroupExecutionMode::Unavailable(GroupUnavailableReason::DriverUnavailable)
            } else {
                GroupExecutionMode::Legacy
            }
        }
        _ => GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
    }
}

/// Classify a failed `groups.capabilities` call. Raw transport/RPC text is never inspected.
pub fn classify_group_capabilities_error(error: &GroupError) -> GroupExecutionMode {
    match error {
        GroupError::MethodUnavailable => {
            GroupExecutionMode::Unavailable(GroupUnavailableReason::GatewayTooOld)
        }
        GroupError::Transport(_) => {
            GroupExecutionMode::Unavailable(GroupUnavailableReason::Unreachable)
        }
        GroupError::Refused { reason, .. } => match reason {
            Some(GroupRefusalReason::RuntimeCoordinationRequired) => {
                GroupExecutionMode::Unavailable(GroupUnavailableReason::DriverUnavailable)
            }
            _ => GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
        },
        GroupError::Other => GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
    }
}

/// Classify a [`ProtocolError`] from `groups.capabilities`.
pub fn classify_group_capabilities_protocol_error(error: &ProtocolError) -> GroupExecutionMode {
    classify_group_capabilities_error(&decode_group_error(error))
}

/// Advertised group methods for a successful capabilities answer.
///
/// Before any successful read the caller uses [`GroupMethods::Unknown`]; once a read succeeds,
/// a missing `methods` list means every action is supported ([`GroupMethods::All`]); an explicit
/// list gates actions to its entries. `groups.discard` is never invented locally — a standalone
/// surface that omits it keeps it hidden while an owning gateway that forwards it may list it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum GroupMethods {
    /// No successful read yet (checking / failed / stale route).
    #[default]
    Unknown,
    /// Successful answer without a `methods` list: all actions are supported.
    All,
    /// Successful answer with an explicit method list.
    Listed(std::collections::BTreeSet<String>),
}

impl GroupMethods {
    pub fn from_capabilities(capabilities: &GroupCapabilities) -> Self {
        capabilities
            .methods
            .as_ref()
            .map(|methods| Self::Listed(methods.iter().cloned().collect()))
            .unwrap_or(Self::All)
    }

    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown)
    }

    /// True only when the gateway confirmed support for `method`.
    pub fn offers_method(&self, method: &str) -> bool {
        match self {
            Self::Unknown => false,
            Self::All => true,
            Self::Listed(methods) => methods.contains(method),
        }
    }

    /// Stop and Deny only end work and an older gateway answers an unknown method harmlessly, so
    /// safety methods remain offered while the method list is still unknown. A successful answer
    /// without a list keeps offering them; a successful explicit list gates them normally.
    pub fn offers_safety_method(&self, method: &str) -> bool {
        matches!(self, Self::Unknown) || self.offers_method(method)
    }
}

pub fn offers_group_method(methods: &GroupMethods, method: &str) -> bool {
    methods.offers_method(method)
}

pub fn offers_group_safety_method(methods: &GroupMethods, method: &str) -> bool {
    methods.offers_safety_method(method)
}

/// Read an explicit method gate from a raw successful capabilities answer. A missing list is
/// [`GroupMethods::All`]; malformed lists are [`GroupMethods::Unknown`] (no action offered).
pub fn group_methods_for_capabilities(value: &Value) -> GroupMethods {
    let Some(object) = value.as_object() else {
        return GroupMethods::Unknown;
    };
    match capability_string_list(object, "methods") {
        Ok(None) => GroupMethods::All,
        Ok(Some(methods)) => GroupMethods::Listed(methods.into_iter().collect()),
        Err(()) => GroupMethods::Unknown,
    }
}

/// `seatable_profiles`: absent or non-array means no filter (older gateways); an array keeps only
/// string entries, and an empty/filtered-out list stays empty so a cautious caller offers no
/// profile rather than silently treating an explicitly empty roster as unrestricted.
pub fn group_seatable_profiles(value: &Value) -> Option<Vec<String>> {
    let items = value.get("seatable_profiles")?.as_array()?;
    Some(
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    )
}

/// Everything the UI/state needs from one successful `groups.capabilities` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupCapabilitiesAssessment {
    pub mode: GroupExecutionMode,
    pub methods: GroupMethods,
    pub seatable_profiles: Option<Vec<String>>,
}

pub fn assess_group_capabilities(value: &Value) -> GroupCapabilitiesAssessment {
    let mode = classify_group_capabilities(value);
    let surface_known = matches!(
        mode,
        GroupExecutionMode::Gateway | GroupExecutionMode::Legacy
    );
    GroupCapabilitiesAssessment {
        mode,
        methods: if surface_known {
            group_methods_for_capabilities(value)
        } else {
            GroupMethods::Unknown
        },
        seatable_profiles: if surface_known {
            group_seatable_profiles(value)
        } else {
            None
        },
    }
}

/// Effective approval choices offered by the gateway for one exact pending approval, limited to
/// the canonical wire values (`once`, `deny`) in offer order. Unknown/newer values are ignored.
pub fn group_approval_choices(action: &GroupPendingAction) -> Vec<GroupApprovalChoice> {
    let Some(preview) = action.approval.as_ref() else {
        return Vec::new();
    };
    let mut choices = Vec::new();
    for raw in &preview.choices {
        let choice = match raw.trim() {
            "once" => GroupApprovalChoice::Once,
            "deny" => GroupApprovalChoice::Deny,
            _ => continue,
        };
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    choices
}

/// Exact `request_id` for `groups.approve`. Both the action and preview fields must agree when
/// both are present; an empty or conflicting id is not safe to send.
pub fn group_approval_request_id(action: &GroupPendingAction) -> Option<&str> {
    let top = action
        .request_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let preview = action
        .approval
        .as_ref()
        .and_then(|approval| approval.request_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty());
    match (top, preview) {
        (Some(a), Some(b)) if a != b => None,
        (Some(a), _) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn group_pending_identity_valid(action: &GroupPendingAction) -> bool {
    !action.member_id.trim().is_empty()
        && !action.task_id.trim().is_empty()
        && action.execution_generation >= 0
}

/// A real command, or the gateway's synthetic plugin approval label `<tool> (plugin approval
/// rule)`, is required before "Allow once" can be offered. Missing/opaque descriptions stay
/// refresh-only.
fn group_approval_details_checkable(action: &GroupPendingAction) -> bool {
    let Some(preview) = action.approval.as_ref() else {
        return false;
    };
    if preview
        .command
        .as_deref()
        .is_some_and(|command| !command.trim().is_empty())
    {
        return true;
    }
    let Some(description) = preview.description.as_deref() else {
        return false;
    };
    let description = description.trim();
    let Some(tool) = description.strip_suffix(" (plugin approval rule)") else {
        return false;
    };
    let tool = tool.trim();
    !tool.is_empty() && tool.chars().count() <= 80 && !tool.chars().any(|ch| ch.is_control())
}

fn group_member_target_kind(member: &GroupRoomMember) -> Option<&str> {
    member
        .target
        .as_ref()
        .and_then(|target| target.get("kind"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
}

fn group_pending_discard_allowed(
    action: &GroupPendingAction,
    roster: &[GroupRoomMember],
    active_profile: &str,
) -> bool {
    let Some(member) = roster
        .iter()
        .find(|member| member.member_id == action.member_id)
    else {
        return false;
    };
    match group_member_target_kind(member) {
        Some("local") => member.profile.trim() == active_profile.trim(),
        Some("peer") => true,
        _ => false,
    }
}

/// Which controls the UI may offer for one exact driver pending action. Unknown/pending method
/// lists hide Retry/Discard/Allow; Deny remains a safety action when offered plus the method list
/// is still unknown. Discard is limited to the active local profile (or a peer explicitly offered
/// by the gateway); another local profile offers only Retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupPendingActionControls {
    pub retry: bool,
    pub discard: bool,
    pub approve_once: bool,
    pub deny: bool,
    pub refresh_approval: bool,
}

impl GroupPendingActionControls {
    pub fn any(&self) -> bool {
        self.retry || self.discard || self.approve_once || self.deny || self.refresh_approval
    }
}

pub fn group_pending_action_controls(
    action: &GroupPendingAction,
    roster: &[GroupRoomMember],
    active_profile: &str,
    methods: &GroupMethods,
) -> GroupPendingActionControls {
    let mut controls = GroupPendingActionControls::default();
    if !group_pending_identity_valid(action) {
        return controls;
    }
    match action.kind {
        GroupPendingActionKind::Retry => {
            controls.retry = methods.offers_method(GROUPS_RETRY);
        }
        GroupPendingActionKind::Discard => {
            if group_pending_discard_allowed(action, roster, active_profile) {
                controls.discard = methods.offers_method(GROUPS_DISCARD);
            } else {
                controls.retry = methods.offers_method(GROUPS_RETRY);
            }
        }
        GroupPendingActionKind::Approval => {
            let request_id = group_approval_request_id(action).is_some();
            let choices = group_approval_choices(action);
            let offers_once = choices.contains(&GroupApprovalChoice::Once);
            let offers_deny = choices.contains(&GroupApprovalChoice::Deny);
            let checkable = request_id && group_approval_details_checkable(action);
            if offers_once && checkable {
                controls.approve_once = methods.offers_method(GROUPS_APPROVE);
            }
            controls.refresh_approval = offers_once && !checkable;
            if offers_deny && request_id {
                controls.deny = methods.offers_safety_method(GROUPS_APPROVE);
            }
        }
        GroupPendingActionKind::Unknown => {}
    }
    controls
}

/// The discussion event a `groups.continue` call should continue, if the latest bounded activity
/// stopped on a work limit that can be extended. A later `room.continued` clears it; message-cap
/// stops and a zero `max_continues` budget are not continueable.
pub fn groups_continue_discussion(
    events: &[GroupLogEvent],
    driver: Option<&GroupDriverStatus>,
) -> Option<String> {
    let max_continues = driver.and_then(|driver| driver.max_continues);
    if max_continues.is_some_and(|max| max <= 0) {
        return None;
    }
    for event in events.iter().rev() {
        let discussion = log_payload_str(event, "discussion_event_id");
        if discussion.is_empty() {
            continue;
        }
        match event.kind.as_str() {
            "room.activity" => {
                if log_payload_str(event, "status") == "bounded"
                    && log_payload_str(event, "reason_code") != "max_messages"
                {
                    if let Some(max) = max_continues {
                        let used = events
                            .iter()
                            .filter(|event| {
                                event.kind == "room.continued"
                                    && log_payload_str(event, "discussion_event_id") == discussion
                            })
                            .count();
                        if used >= max.max(0) as usize {
                            return None;
                        }
                    }
                    return Some(discussion.to_owned());
                }
                return None;
            }
            "room.continued" => return None,
            _ => {}
        }
    }
    None
}

/// True only when a structured `peer_unreachable` refusal's `data.detail` mentions an outdated
/// peer that cannot confirm the action. The raw detail is never retained for display.
pub fn group_error_mentions_outdated_peer(error: &ProtocolError) -> bool {
    let ProtocolError::Rpc {
        data: Some(data), ..
    } = error
    else {
        return false;
    };
    let reason = data.get("reason").and_then(Value::as_str);
    if reason != Some("peer_unreachable") {
        return false;
    }
    let Some(detail) = data.get("detail").and_then(Value::as_str) else {
        return false;
    };
    let detail = detail.to_ascii_lowercase();
    [
        "too old",
        "outdated",
        "unsupported version",
        "older version",
        "update hermes",
    ]
    .iter()
    .any(|needle| detail.contains(needle))
}

/// Why a `groups.list` page sequence cannot be continued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupListPaginationError {
    /// `next_offset` was equal to or lower than the offset just read (or negative), so continuing
    /// would loop or re-read the same page forever.
    NonAdvancing,
}

/// Validate the `next_offset` continuation of a `groups.list` page. `None` ends the list; a
/// positive advance past `current_offset` is accepted; equal/backwards/negative cursors are
/// rejected instead of looping.
pub fn validate_group_list_next_offset(
    current_offset: i64,
    next_offset: Option<i64>,
) -> Result<Option<i64>, GroupListPaginationError> {
    if current_offset < 0 {
        return Err(GroupListPaginationError::NonAdvancing);
    }
    match next_offset {
        None => Ok(None),
        Some(next) if next > current_offset && next >= 0 => Ok(Some(next)),
        Some(_) => Err(GroupListPaginationError::NonAdvancing),
    }
}

// ── Room log paging and derived room status ──────────────────────────────────────────────────

/// A running member with no sign of life for this many seconds reads as stalled.
pub const GROUP_STALL_AFTER_SECONDS: f64 = 120.0;

/// Why a `groups.log` page cannot be appended after the current cursor. Messages are static.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupLogCursorError {
    /// The cursor was negative or otherwise invalid.
    InvalidCursor,
    /// The fresh events would leave a hole or repeat/reverse a sequence.
    NonContiguous,
}

impl fmt::Display for GroupLogCursorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCursor => f.write_str("invalid group log cursor"),
            Self::NonContiguous => f.write_str("group log page is not contiguous after its cursor"),
        }
    }
}

impl std::error::Error for GroupLogCursorError {}

/// Keep only events after `cursor` and require them to be contiguous from `cursor + 1`.
/// Already-held events (`seq <= cursor`) are skipped, matching the gateway's append-only log;
/// gaps, duplicates and backwards sequences are refused so the view always holds a prefix.
pub fn group_log_page_after(
    cursor: i64,
    events: &[GroupLogEvent],
) -> Result<Vec<GroupLogEvent>, GroupLogCursorError> {
    if cursor < 0 {
        return Err(GroupLogCursorError::InvalidCursor);
    }
    let fresh: Vec<GroupLogEvent> = events
        .iter()
        .filter(|event| event.seq > cursor)
        .cloned()
        .collect();
    for (index, event) in fresh.iter().enumerate() {
        let expected = cursor
            .checked_add(1)
            .and_then(|first| first.checked_add(index as i64))
            .ok_or(GroupLogCursorError::InvalidCursor)?;
        if event.seq != expected {
            return Err(GroupLogCursorError::NonContiguous);
        }
    }
    Ok(fresh)
}

/// True when a fresh `groups.state` answer means the room log must start over: its authority
/// epoch changed, or a re-hosted log is shorter than what the view already showed.
pub fn group_log_should_reset(
    current_epoch: Option<i64>,
    last_shown_seq: i64,
    next_epoch: i64,
    latest_seq: Option<i64>,
) -> bool {
    current_epoch != Some(next_epoch) || latest_seq.is_some_and(|latest| latest < last_shown_seq)
}

fn log_payload_str<'a>(event: &'a GroupLogEvent, key: &str) -> &'a str {
    event.payload.get(key).and_then(Value::as_str).unwrap_or("")
}

fn log_payload_integer(event: &GroupLogEvent, key: &str) -> Option<i64> {
    let value = event.payload.get(key)?;
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|value| value.is_finite() && value.fract() == 0.0)
                .map(|value| value as i64)
        }),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn log_is_user_message(event: &GroupLogEvent) -> bool {
    event.kind == "message.user" || event.kind == "message"
}

fn log_thread_id(event: &GroupLogEvent) -> &str {
    log_payload_str(event, "thread_id")
}

/// Each thread's current discussion: its newest user message's `event_id`.
pub fn group_thread_discussions(events: &[GroupLogEvent]) -> HashMap<String, String> {
    let mut discussions = HashMap::new();
    for event in events {
        if log_is_user_message(event) && !event.event_id.is_empty() {
            discussions.insert(log_thread_id(event).to_owned(), event.event_id.clone());
        }
    }
    discussions
}

/// The thread a room is read in: the explicit reply thread, else the newest user message's.
pub fn group_focus_thread(events: &[GroupLogEvent], reply_thread: Option<&str>) -> Option<String> {
    if let Some(thread) = reply_thread.filter(|thread| !thread.is_empty()) {
        return Some(thread.to_owned());
    }
    events
        .iter()
        .rev()
        .find_map(|event| log_is_user_message(event).then(|| log_thread_id(event).to_owned()))
}

/// One member's last turn outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupMemberOutcomeKind {
    Cancelled,
    Failed,
    Passed,
    Replied,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMemberOutcome {
    pub kind: GroupMemberOutcomeKind,
    /// Short reason for a failure (`reason_code`, else the error's first non-empty line).
    pub reason: Option<String>,
    /// Full error text (no raw transport/RPC payloads).
    pub detail: Option<String>,
}

fn terminal_outcome(event: &GroupLogEvent) -> Option<GroupMemberOutcome> {
    match event.kind.as_str() {
        "turn.settled" => {
            let passed = event
                .payload
                .get("passed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(GroupMemberOutcome {
                kind: if passed {
                    GroupMemberOutcomeKind::Passed
                } else {
                    GroupMemberOutcomeKind::Replied
                },
                reason: None,
                detail: None,
            })
        }
        "turn.failed" => {
            let error = log_payload_str(event, "error");
            let reason_code = log_payload_str(event, "reason_code").trim();
            let reason = if !reason_code.is_empty() {
                Some(reason_code.to_owned())
            } else {
                error
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .map(str::to_owned)
            };
            Some(GroupMemberOutcome {
                kind: GroupMemberOutcomeKind::Failed,
                reason,
                detail: (!error.is_empty()).then(|| error.to_owned()),
            })
        }
        "turn.cancelled" => Some(GroupMemberOutcome {
            kind: GroupMemberOutcomeKind::Cancelled,
            reason: None,
            detail: None,
        }),
        "turn.deferred" if log_payload_str(event, "reason") == "member_unavailable" => {
            Some(GroupMemberOutcome {
                kind: GroupMemberOutcomeKind::Unavailable,
                reason: None,
                detail: None,
            })
        }
        _ => None,
    }
}

/// Each member's last turn outcome, read per thread: only turns belonging to that thread's
/// current discussion count, and later turns win. A newer user message in a thread supersedes
/// older outcomes there without hiding another thread's outcome.
pub fn group_member_outcomes(events: &[GroupLogEvent]) -> HashMap<String, GroupMemberOutcome> {
    let discussions = group_thread_discussions(events);
    let mut outcomes = HashMap::new();
    for event in events {
        let member = log_payload_str(event, "member_id");
        if member.is_empty() {
            continue;
        }
        let Some(outcome) = terminal_outcome(event) else {
            continue;
        };
        let thread = log_thread_id(event);
        let Some(current) = discussions.get(thread) else {
            continue;
        };
        if log_payload_str(event, "discussion_event_id") != current {
            continue;
        }
        outcomes.insert(member.to_owned(), outcome);
    }
    outcomes
}

/// One member's live outcome/status, derived without reading the wall clock.
#[derive(Debug, Clone, PartialEq)]
pub enum GroupMemberStatus {
    Idle,
    Queued,
    Working {
        started_at: Option<f64>,
        last_sign_at: Option<f64>,
        tool: Option<String>,
    },
    Failed {
        reason: Option<String>,
        detail: Option<String>,
    },
    Passed,
    Replied,
    Cancelled,
    Unavailable,
}

/// One live task row (running outranks queued) beats the last recorded outcome.
pub fn group_member_status(
    member_id: &str,
    activity: &[GroupMemberActivity],
    outcomes: &HashMap<String, GroupMemberOutcome>,
) -> GroupMemberStatus {
    let rows: Vec<&GroupMemberActivity> = activity
        .iter()
        .filter(|row| row.member_id == member_id)
        .collect();
    if let Some(running) = rows.iter().copied().find(|row| row.status != "queued") {
        let last_sign_at = running.progress_at.or(running.started_at);
        return GroupMemberStatus::Working {
            started_at: running.started_at,
            last_sign_at,
            tool: running.tool.clone().filter(|tool| !tool.is_empty()),
        };
    }
    if !rows.is_empty() {
        return GroupMemberStatus::Queued;
    }
    match outcomes.get(member_id) {
        Some(outcome) => match outcome.kind {
            GroupMemberOutcomeKind::Cancelled => GroupMemberStatus::Cancelled,
            GroupMemberOutcomeKind::Failed => GroupMemberStatus::Failed {
                reason: outcome.reason.clone(),
                detail: outcome.detail.clone(),
            },
            GroupMemberOutcomeKind::Passed => GroupMemberStatus::Passed,
            GroupMemberOutcomeKind::Replied => GroupMemberStatus::Replied,
            GroupMemberOutcomeKind::Unavailable => GroupMemberStatus::Unavailable,
        },
        None => GroupMemberStatus::Idle,
    }
}

/// True only for a running member (queued and finished members are not busy).
pub fn group_is_busy_status(status: &GroupMemberStatus) -> bool {
    matches!(status, GroupMemberStatus::Working { .. })
}

/// How a running member reads at `now_s`: stalled once it has been quiet for the threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupBusyStatus {
    pub stalled: bool,
    pub elapsed_s: Option<f64>,
    pub quiet_s: Option<f64>,
    pub tool: Option<String>,
}

pub fn group_busy_at(status: &GroupMemberStatus, now_s: f64) -> Option<GroupBusyStatus> {
    let GroupMemberStatus::Working {
        started_at,
        last_sign_at,
        tool,
    } = status
    else {
        return None;
    };
    let elapsed_s = started_at.map(|started| (now_s - started).max(0.0));
    let quiet_s = last_sign_at.map(|signed| (now_s - signed).max(0.0));
    Some(GroupBusyStatus {
        stalled: quiet_s.is_some_and(|quiet| quiet >= GROUP_STALL_AFTER_SECONDS),
        elapsed_s,
        quiet_s,
        tool: tool.clone(),
    })
}

/// Where a room's current discussion is in its round cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupRoomCycle {
    Working {
        round: i64,
        max_rounds: Option<i64>,
        /// The live members of the thread whose round is shown.
        members: Vec<String>,
    },
    Bounded,
    MessageCap,
    Settled,
    Stopped,
    StopRequested,
}

fn room_ending(event: &GroupLogEvent) -> Option<GroupRoomCycle> {
    match event.kind.as_str() {
        "room.activity" => match log_payload_str(event, "status") {
            "settled" => Some(GroupRoomCycle::Settled),
            "bounded" => {
                if log_payload_str(event, "reason_code") == "max_messages" {
                    Some(GroupRoomCycle::MessageCap)
                } else {
                    Some(GroupRoomCycle::Bounded)
                }
            }
            _ => None,
        },
        "room.stop_requested" => Some(GroupRoomCycle::StopRequested),
        _ => None,
    }
}

fn room_ended(events: &[GroupLogEvent], discussion: Option<&str>) -> Option<GroupRoomCycle> {
    let discussion = discussion.filter(|discussion| !discussion.is_empty())?;
    let user_at = events
        .iter()
        .position(|event| event.event_id == discussion)?;
    let mut result = None;
    for event in events.iter().skip(user_at + 1) {
        if let Some(ending) = room_ending(event) {
            let scoped = event.kind == "room.stop_requested"
                || log_payload_str(event, "discussion_event_id") == discussion;
            if scoped {
                result = Some(ending);
            }
        }
    }
    result
}

fn guessed_round(events: &[GroupLogEvent], discussion: Option<&str>, live: &[String]) -> i64 {
    let mut round = -1i64;
    let mut done_in_round: HashMap<i64, std::collections::HashSet<String>> = HashMap::new();
    for event in events {
        let Some(index) = log_payload_integer(event, "round_index") else {
            continue;
        };
        if index < 0 || terminal_outcome(event).is_none() {
            continue;
        }
        let Some(discussion) = discussion.filter(|discussion| !discussion.is_empty()) else {
            continue;
        };
        if log_payload_str(event, "discussion_event_id") != discussion {
            continue;
        }
        round = round.max(index);
        done_in_round
            .entry(index)
            .or_default()
            .insert(log_payload_str(event, "member_id").to_owned());
    }
    if round < 0 {
        return 0;
    }
    if live.iter().any(|member| {
        done_in_round
            .get(&round)
            .is_some_and(|done| done.contains(member))
    }) {
        round + 1
    } else {
        round
    }
}

/// True only when a stop has been confirmed: the driver is not working, no live activity or
/// pending action remains, and every task count is finished/settled.
pub fn group_stop_confirmed(driver: Option<&GroupDriverStatus>) -> bool {
    let Some(driver) = driver else {
        return false;
    };
    !driver.working
        && driver.member_activity.is_empty()
        && driver.pending_actions.is_empty()
        && driver.counts.iter().all(|(status, count)| {
            *count == 0 || matches!(status.as_str(), "settled" | "cancelled" | "failed")
        })
}

/// Compute the room cycle from the log, live member activity, max rounds and focus thread.
/// The round is the live tasks' own thread (focused thread with live work first, else whichever
/// thread works, else the focused thread's queued work). `stopped` requires `stop_confirmed`.
pub fn group_room_cycle(
    events: &[GroupLogEvent],
    activity: &[GroupMemberActivity],
    max_rounds: Option<i64>,
    focus: Option<&str>,
    stop_confirmed: bool,
) -> Option<GroupRoomCycle> {
    let discussions = group_thread_discussions(events);
    if discussions.is_empty() {
        return None;
    }
    let default_focus = focus
        .filter(|focus| !focus.is_empty())
        .map(str::to_owned)
        .or_else(|| group_focus_thread(events, None));
    let focus = default_focus.as_deref();
    if activity.is_empty() {
        let cycle = room_ended(
            events,
            focus.and_then(|thread| discussions.get(thread).map(String::as_str)),
        );
        return match cycle {
            Some(GroupRoomCycle::StopRequested) if stop_confirmed => Some(GroupRoomCycle::Stopped),
            other => other,
        };
    }

    let is_live = |row: &GroupMemberActivity| row.status != "queued";
    let in_thread = |thread: &str| -> Vec<&GroupMemberActivity> {
        activity
            .iter()
            .filter(|row| row.thread_id.as_deref() == Some(thread))
            .collect()
    };
    let in_focus = focus.map(in_thread).unwrap_or_default();
    let running_thread = activity
        .iter()
        .find(|row| is_live(row) && row.thread_id.is_some())
        .and_then(|row| row.thread_id.clone());
    let owning: Vec<&GroupMemberActivity> = if in_focus.iter().any(|row| is_live(row)) {
        in_focus
    } else if let Some(thread) = running_thread.as_deref() {
        in_thread(thread)
    } else if !in_focus.is_empty() {
        in_focus
    } else {
        activity.iter().collect()
    };
    let rounds: Vec<i64> = owning
        .iter()
        .filter_map(|row| row.round_index)
        .filter(|index| *index >= 0)
        .collect();
    let thread = owning
        .iter()
        .find_map(|row| row.thread_id.clone())
        .or_else(|| focus.map(str::to_owned));
    let live: Vec<String> = owning
        .iter()
        .filter(|row| is_live(row))
        .map(|row| row.member_id.clone())
        .collect();
    let current = if rounds.is_empty() {
        guessed_round(
            events,
            thread
                .as_deref()
                .and_then(|thread| discussions.get(thread).map(String::as_str)),
            &live,
        )
    } else {
        *rounds.iter().max().unwrap_or(&0)
    };
    let max = max_rounds.filter(|rounds| *rounds > 0);
    Some(GroupRoomCycle::Working {
        round: current.saturating_add(1),
        max_rounds: max,
        members: live,
    })
}

/// Convenience wrapper over [`group_room_cycle`] using `driver_status` for activity, max rounds
/// and stop confirmation and the newest user message for the focus thread.
pub fn group_room_cycle_from_driver(
    events: &[GroupLogEvent],
    driver: Option<&GroupDriverStatus>,
    focus: Option<&str>,
) -> Option<GroupRoomCycle> {
    let focus = focus
        .map(str::to_owned)
        .or_else(|| group_focus_thread(events, None));
    let activity = driver
        .map(|driver| driver.member_activity.as_slice())
        .unwrap_or(&[]);
    group_room_cycle(
        events,
        activity,
        driver.and_then(|driver| driver.max_rounds),
        focus.as_deref(),
        group_stop_confirmed(driver),
    )
}

/// A visible handoff: a member's reply mentioning a teammate who then took a turn in the same
/// discussion. Display only; routing is the gateway's business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRoomHandoff {
    pub after_seq: i64,
    pub from: String,
    pub to: String,
}

fn group_text_mentions(text: &str, handle: &str) -> bool {
    if handle.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    let needle = format!("@{}", handle.to_lowercase());
    let mut search_from = 0usize;
    while let Some(relative) = text[search_from..].find(&needle) {
        let at = search_from + relative;
        let after = at + needle.len();
        let before_ok = text[..at]
            .chars()
            .next_back()
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '@'));
        let after_ok = text[after..]
            .chars()
            .next()
            .is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'));
        if before_ok && after_ok {
            return true;
        }
        search_from = after;
    }
    false
}

pub fn group_room_handoffs(
    events: &[GroupLogEvent],
    members: &[GroupRoomMember],
) -> Vec<GroupRoomHandoff> {
    let mut per_discussion: HashMap<(String, String), usize> = HashMap::new();
    let mut last_any: HashMap<String, usize> = HashMap::new();
    for (index, event) in events.iter().enumerate() {
        let member = log_payload_str(event, "member_id");
        if !member.is_empty() && terminal_outcome(event).is_some() {
            per_discussion.insert(
                (
                    member.to_owned(),
                    log_payload_str(event, "discussion_event_id").to_owned(),
                ),
                index,
            );
            last_any.insert(member.to_owned(), index);
        }
    }
    let mut handoffs = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let from = if event.kind == "message.member" && event.actor.kind == "member" {
            event.actor.id.as_str()
        } else {
            ""
        };
        if from.is_empty() {
            continue;
        }
        let text = {
            let text = log_payload_str(event, "text");
            if !text.is_empty() {
                text
            } else {
                log_payload_str(event, "content")
            }
        };
        if text.is_empty() {
            continue;
        }
        let discussion = log_payload_str(event, "discussion_event_id");
        for member in members {
            if member.member_id == from || member.handle.is_empty() {
                continue;
            }
            let turn_at = if discussion.is_empty() {
                last_any.get(&member.member_id).copied()
            } else {
                per_discussion
                    .get(&(member.member_id.clone(), discussion.to_owned()))
                    .copied()
            };
            if turn_at.is_some_and(|turn| turn > index) && group_text_mentions(text, &member.handle)
            {
                handoffs.push(GroupRoomHandoff {
                    after_seq: event.seq,
                    from: from.to_owned(),
                    to: member.member_id.clone(),
                });
            }
        }
    }
    handoffs
}

// ── Response DTOs ─────────────────────────────────────────────────────────────────────────────

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRoomEndpoint {
    pub available: bool,
    pub url: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub transport_security: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRoomLink {
    pub enabled: bool,
    pub profile: Option<String>,
    pub catalog: Option<Value>,
    pub endpoint: Option<GroupRoomEndpoint>,
    pub reason: Option<String>,
}

/// `groups.capabilities` response. Missing/newer fields are tolerated; `methods` stays `None` when
/// the gateway did not advertise a list (all group actions are then treated as offered).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupCapabilities {
    pub protocol_version: i64,
    pub driver: bool,
    pub persistent_process: bool,
    #[serde(deserialize_with = "null_default")]
    pub authority_gateway_id: String,
    pub room_link: Option<GroupRoomLink>,
    pub features: Vec<String>,
    pub methods: Option<Vec<String>>,
    pub max_log_limit: i64,
    pub seatable_profiles: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRoomMember {
    #[serde(deserialize_with = "null_default")]
    pub member_id: String,
    #[serde(deserialize_with = "null_default")]
    pub profile: String,
    #[serde(deserialize_with = "null_default")]
    pub handle: String,
    #[serde(deserialize_with = "null_default")]
    pub display_name: String,
    pub target: Option<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRoom {
    #[serde(deserialize_with = "null_default")]
    pub room_id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    pub members: Vec<GroupRoomMember>,
    #[serde(deserialize_with = "null_default")]
    pub authority_gateway_id: String,
    pub authority_epoch: i64,
    pub revision: i64,
    pub updated_at: f64,
    pub disbanded_at: Option<f64>,
    pub latest_seq: Option<i64>,
}

/// One page returned by `groups.list`; `next_offset` is the continuation cursor or `None` at the
/// end.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupListPage {
    pub rooms: Vec<GroupRoom>,
    pub next_offset: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupContext {
    #[serde(deserialize_with = "null_default")]
    pub purpose: String,
    #[serde(deserialize_with = "null_default")]
    pub notes: String,
    pub routing: GroupRouting,
    #[serde(deserialize_with = "null_default")]
    pub lead_member_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupPendingActionKind {
    Approval,
    Retry,
    Discard,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupApprovalPreview {
    pub request_id: Option<String>,
    pub prompt_id: Option<String>,
    pub command: Option<String>,
    pub description: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub choices: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupPendingAction {
    pub kind: GroupPendingActionKind,
    #[serde(deserialize_with = "null_default")]
    pub member_id: String,
    #[serde(deserialize_with = "null_default")]
    pub task_id: String,
    pub execution_generation: i64,
    pub request_id: Option<String>,
    pub approval: Option<GroupApprovalPreview>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupMemberActivity {
    #[serde(deserialize_with = "null_default")]
    pub member_id: String,
    #[serde(deserialize_with = "null_default")]
    pub status: String,
    pub thread_id: Option<String>,
    pub round_index: Option<i64>,
    pub started_at: Option<f64>,
    pub tool: Option<String>,
    pub progress_at: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupPeerRouteStatus {
    #[serde(deserialize_with = "null_default")]
    pub room_id: String,
    #[serde(deserialize_with = "null_default")]
    pub member_id: String,
    #[serde(deserialize_with = "null_default")]
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupDriverStatus {
    pub running: bool,
    pub working: bool,
    pub blocked: bool,
    pub counts: HashMap<String, i64>,
    pub pending_actions: Vec<GroupPendingAction>,
    pub member_activity: Vec<GroupMemberActivity>,
    pub last_error: Option<String>,
    pub max_rounds: Option<i64>,
    pub max_continues: Option<i64>,
    pub routing_modes: Option<Vec<String>>,
    pub peer_routes: Vec<GroupPeerRouteStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupLogActor {
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub display_name: String,
    #[serde(deserialize_with = "null_default")]
    pub profile: String,
    #[serde(deserialize_with = "null_default")]
    pub connection_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupLogEvent {
    pub seq: i64,
    #[serde(deserialize_with = "null_default")]
    pub event_id: String,
    #[serde(deserialize_with = "null_default")]
    pub room_id: String,
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    pub payload: Value,
    pub actor: GroupLogActor,
    pub created_at: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupLogPage {
    pub events: Vec<GroupLogEvent>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupState {
    pub room: GroupRoom,
    pub context: Option<GroupContext>,
    pub driver_status: Option<GroupDriverStatus>,
    pub change_events: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRoomResult {
    pub room: GroupRoom,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupContextResult {
    pub context: GroupContext,
    pub event: GroupLogEvent,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupTombstone {
    #[serde(deserialize_with = "null_default")]
    pub room_id: String,
    pub disbanded_at: f64,
    pub idempotent: bool,
    pub history_expired: Option<bool>,
    pub event: Option<GroupLogEvent>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupDisbandResult {
    pub tombstone: GroupTombstone,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupSendResult {
    pub event: GroupLogEvent,
    pub client_event_id: Option<String>,
    #[serde(default = "default_true")]
    pub accepted: bool,
    #[serde(default = "default_true")]
    pub driver_started: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupStopResult {
    pub cancelled: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupContinueResult {
    #[serde(default = "default_true")]
    pub continued: bool,
    pub event: GroupLogEvent,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupTaskReceipt {
    #[serde(deserialize_with = "null_default")]
    pub room_id: String,
    #[serde(deserialize_with = "null_default")]
    pub task_id: String,
    #[serde(deserialize_with = "null_default")]
    pub thread_id: String,
    #[serde(deserialize_with = "null_default")]
    pub turn_id: String,
    #[serde(deserialize_with = "null_default")]
    pub status: String,
    pub execution_generation: i64,
    pub cancel_generation: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupRetryResult {
    #[serde(default = "default_true")]
    pub retried: bool,
    pub task: GroupTaskReceipt,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupDiscardResult {
    #[serde(default = "default_true")]
    pub discarded: bool,
    pub task: GroupTaskReceipt,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupApproveResult {
    #[serde(default = "default_true")]
    pub approved: bool,
    pub result: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupAttachment {
    #[serde(deserialize_with = "null_default")]
    pub attachment_id: String,
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    pub size: i64,
    #[serde(deserialize_with = "null_default")]
    pub mime: String,
    #[serde(deserialize_with = "null_default")]
    pub sha256: String,
    #[serde(deserialize_with = "null_default")]
    pub state: String,
    pub created_at: f64,
    pub idempotent: bool,
    pub event_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupAttachmentBytes {
    #[serde(deserialize_with = "null_default")]
    pub attachment_id: String,
    #[serde(deserialize_with = "null_default")]
    pub kind: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    pub size: i64,
    #[serde(deserialize_with = "null_default")]
    pub mime: String,
    #[serde(deserialize_with = "null_default")]
    pub sha256: String,
    #[serde(deserialize_with = "null_default")]
    pub state: String,
    pub created_at: f64,
    pub idempotent: bool,
    pub event_id: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub data_base64: String,
}

pub type GroupAttachmentUploadResult = GroupAttachment;
pub type GroupAttachmentDownloadResult = GroupAttachmentBytes;

/// The only manifest fields a room message sends or a client keeps from an upload answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupAttachmentManifest {
    pub attachment_id: String,
    pub kind: String,
    pub name: String,
    pub mime: String,
    pub size: i64,
}

/// Download bytes with their verified manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAttachmentData {
    pub manifest: GroupAttachmentManifest,
    pub bytes: Vec<u8>,
}

fn valid_attachment_name_char(ch: char) -> bool {
    !ch.is_control() && ch != '/' && ch != '\\'
}

/// Strict upload/name validation matching the gateway's bounded basename rule.
pub fn validate_group_attachment_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Attachment name is empty.".to_owned());
    }
    if name.chars().count() > GROUP_ATTACHMENT_NAME_MAX_CHARS {
        return Err(format!(
            "Attachment name must be {GROUP_ATTACHMENT_NAME_MAX_CHARS} characters or fewer."
        ));
    }
    if name == "." || name == ".." {
        return Err("Attachment name must be a file name, not a path.".to_owned());
    }
    if !name.chars().all(valid_attachment_name_char) {
        return Err(
            "Attachment name must be a single file name without paths or control characters."
                .to_owned(),
        );
    }
    Ok(name.to_owned())
}

/// Sanitize an untrusted download name into a safe basename for the Save dialog.
pub fn safe_group_attachment_download_name(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut cleaned: String = leaf
        .chars()
        .map(|ch| if ch.is_control() { '_' } else { ch })
        .collect();
    cleaned = cleaned.trim().trim_end_matches('.').trim().to_owned();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }
    cleaned = cleaned.trim_matches(['.', ' ']).to_owned();
    if cleaned.is_empty() {
        cleaned = "attachment".to_owned();
    }
    cleaned
        .chars()
        .take(GROUP_ATTACHMENT_NAME_MAX_CHARS)
        .collect()
}

/// Normalize and validate one `type/subtype` MIME value (lowercase, bounded tokens).
pub fn normalize_group_attachment_mime(raw: &str) -> Result<String, String> {
    let mime = raw.trim().to_ascii_lowercase();
    if mime.is_empty() {
        return Err("Attachment MIME type is missing.".to_owned());
    }
    if mime.len() > GROUP_ATTACHMENT_MIME_MAX_CHARS {
        return Err("Attachment MIME type is too long.".to_owned());
    }
    let valid_token = |part: &str| {
        !part.is_empty()
            && part.chars().all(|ch| {
                ch.is_ascii_alphanumeric()
                    || matches!(ch, '!' | '#' | '$' | '&' | '^' | '_' | '.' | '+' | '-')
            })
    };
    let Some((kind, subtype)) = mime.split_once('/') else {
        return Err("Attachment MIME type is invalid.".to_owned());
    };
    if !valid_token(kind) || !valid_token(subtype) {
        return Err("Attachment MIME type is invalid.".to_owned());
    }
    Ok(mime)
}

/// Attachment kind derived from a normalized MIME type.
pub fn group_attachment_kind_for_mime(mime: &str) -> &'static str {
    if mime.starts_with("image/") {
        "image"
    } else if mime == "application/pdf" {
        "pdf"
    } else {
        "file"
    }
}

/// Sniff known file signatures; generic bytes never get a guessed executable type.
pub fn sniff_group_attachment_mime(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if data.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "image/gif"
    } else if data.starts_with(b"BM") {
        "image/bmp"
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else if data.starts_with(b"%PDF-") {
        "application/pdf"
    } else if data.starts_with(b"PK\x03\x04") {
        "application/zip"
    } else if data.starts_with(b"\x1f\x8b") {
        "application/gzip"
    } else if !data.contains(&0) && std::str::from_utf8(data).is_ok() {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

/// Infer a conservative MIME type from a filename extension, falling back to `application/octet-stream`.
pub fn group_attachment_mime_for_name(name: &str) -> String {
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
    .to_owned()
}

/// Validate one upload payload against the gateway's kind/MIME/size/magic-byte rules.
pub fn validate_group_attachment_bytes(kind: &str, mime: &str, data: &[u8]) -> Result<(), String> {
    let mime = normalize_group_attachment_mime(mime)?;
    if !matches!(kind, "image" | "pdf" | "file") {
        return Err("Attachment kind must be image, pdf, or file.".to_owned());
    }
    if data.is_empty() {
        return Err("Attachment is empty.".to_owned());
    }
    if data.len() > GROUP_ATTACHMENT_MAX_BYTES {
        return Err("Attachment exceeds the 15 MB per-file limit.".to_owned());
    }
    let sniffed = sniff_group_attachment_mime(data);
    match kind {
        "image" => {
            if !mime.starts_with("image/") {
                return Err("Image attachments require an image MIME type.".to_owned());
            }
            if sniffed != mime {
                return Err("Image bytes do not match the declared MIME type.".to_owned());
            }
        }
        "pdf" => {
            if mime != "application/pdf" || sniffed != "application/pdf" {
                return Err("PDF bytes do not match application/pdf.".to_owned());
            }
        }
        _ => {
            if mime.starts_with("image/") || mime == "application/pdf" {
                return Err(
                    "Image and PDF MIME types require their matching attachment kind.".to_owned(),
                );
            }
            if mime.starts_with("text/") && (mime != "text/plain" || sniffed != "text/plain") {
                return Err(
                    "Only valid UTF-8 text/plain is supported for text attachments.".to_owned(),
                );
            }
        }
    }
    Ok(())
}

/// Validate a manifest as it must appear in `groups.send` (exact five fields already represented).
pub fn validate_group_attachment_manifest(
    manifest: &GroupAttachmentManifest,
) -> Result<(), String> {
    let id = manifest.attachment_id.trim();
    if id.is_empty() || id.len() > 128 {
        return Err("Attachment id is invalid.".to_owned());
    }
    let mut chars = id.chars();
    if !chars.next().is_some_and(|ch| ch.is_ascii_alphanumeric())
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'))
    {
        return Err("Attachment id is invalid.".to_owned());
    }
    if !matches!(manifest.kind.as_str(), "image" | "pdf" | "file") {
        return Err("Attachment kind must be image, pdf, or file.".to_owned());
    }
    let name = validate_group_attachment_name(&manifest.name)?;
    let mime = normalize_group_attachment_mime(&manifest.mime)?;
    if manifest.kind == "image" && !mime.starts_with("image/") {
        return Err("Image attachments require an image MIME type.".to_owned());
    }
    if manifest.kind == "pdf" && mime != "application/pdf" {
        return Err("PDF attachments require application/pdf.".to_owned());
    }
    if mime.starts_with("image/") && manifest.kind != "image" {
        return Err("Image MIME types require the image kind.".to_owned());
    }
    if mime == "application/pdf" && manifest.kind != "pdf" {
        return Err("application/pdf requires the pdf kind.".to_owned());
    }
    if mime.starts_with("text/") && mime != "text/plain" {
        return Err("Only text/plain is supported for text attachments.".to_owned());
    }
    if manifest.size <= 0 || manifest.size as usize > GROUP_ATTACHMENT_MAX_BYTES {
        return Err("Attachment size is outside the 15 MB per-file limit.".to_owned());
    }
    let _ = name;
    Ok(())
}

/// Validate a message's manifest list: at most 8 unique ids, at most 25 MB total.
pub fn validate_group_attachment_manifests(
    manifests: &[GroupAttachmentManifest],
) -> Result<(), String> {
    if manifests.len() > GROUP_ATTACHMENTS_PER_MESSAGE_MAX {
        return Err(format!(
            "A message can include at most {GROUP_ATTACHMENTS_PER_MESSAGE_MAX} attachments."
        ));
    }
    let mut ids = std::collections::HashSet::new();
    let mut total: usize = 0;
    for manifest in manifests {
        validate_group_attachment_manifest(manifest)?;
        let id = manifest.attachment_id.trim().to_ascii_lowercase();
        if !ids.insert(id) {
            return Err("Attachment ids must be unique within one message.".to_owned());
        }
        total = total.saturating_add(manifest.size.max(0) as usize);
    }
    if total > GROUP_MESSAGE_ATTACHMENTS_MAX_BYTES {
        return Err("Attachments exceed the 25 MB per-message total size limit.".to_owned());
    }
    Ok(())
}

/// Parse one manifest object, ignoring extra storage metadata unless `strict_keys` is set.
pub fn parse_group_attachment_manifest(
    value: &Value,
    strict_keys: bool,
) -> Result<GroupAttachmentManifest, String> {
    let Some(object) = value.as_object() else {
        return Err("Attachment response is not an object.".to_owned());
    };
    if strict_keys {
        let keys: std::collections::BTreeSet<&str> = object.keys().map(String::as_str).collect();
        let expected: std::collections::BTreeSet<&str> =
            ["attachment_id", "kind", "name", "mime", "size"]
                .into_iter()
                .collect();
        if keys != expected {
            return Err(
                "Attachment manifest must contain only attachment_id, kind, name, mime and size."
                    .to_owned(),
            );
        }
    }
    let field = |key: &str| {
        object
            .get(key)
            .ok_or_else(|| format!("Attachment response is missing {key}."))
    };
    let string = |key: &str| {
        field(key)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("Attachment {key} must be a string."))
    };
    let size = field("size")?
        .as_i64()
        .ok_or_else(|| "Attachment size must be an integer.".to_owned())?;
    let manifest = GroupAttachmentManifest {
        attachment_id: string("attachment_id")?,
        kind: string("kind")?,
        name: string("name")?,
        mime: string("mime")?,
        size,
    };
    validate_group_attachment_manifest(&manifest)?;
    Ok(manifest)
}

/// Parse the upload receipt to its safe five-field manifest, dropping storage metadata/paths.
pub fn parse_group_attachment_upload_response(
    value: &Value,
) -> Result<GroupAttachmentManifest, String> {
    let candidate = value.get("attachment").unwrap_or(value);
    parse_group_attachment_manifest(candidate, false)
}

fn decode_group_base64_strict(raw: &str) -> Result<Vec<u8>, String> {
    if raw.is_empty() {
        return Err("Attachment data is empty.".to_owned());
    }
    if raw.trim_start().to_ascii_lowercase().starts_with("data:") {
        return Err("Data URLs are not accepted for room attachments.".to_owned());
    }
    let maximum_encoded = GROUP_ATTACHMENT_MAX_BYTES.div_ceil(3) * 4;
    if raw.len() > maximum_encoded + 4 {
        return Err("Attachment exceeds the 15 MB per-file limit.".to_owned());
    }
    let bytes = raw.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("Attachment data is not valid base64.".to_owned());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let decode = |ch: u8| -> Option<u8> {
        match ch {
            b'A'..=b'Z' => Some(ch - b'A'),
            b'a'..=b'z' => Some(ch - b'a' + 26),
            b'0'..=b'9' => Some(ch - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let last = index + 1 == bytes.len() / 4;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        if (pad2 && !pad3) || ((pad2 || pad3) && !last) {
            return Err("Attachment data is not valid base64.".to_owned());
        }
        let a =
            decode(chunk[0]).ok_or_else(|| "Attachment data is not valid base64.".to_owned())?;
        let b =
            decode(chunk[1]).ok_or_else(|| "Attachment data is not valid base64.".to_owned())?;
        let c = if pad2 {
            0
        } else {
            decode(chunk[2]).ok_or_else(|| "Attachment data is not valid base64.".to_owned())?
        };
        let d = if pad3 {
            0
        } else {
            decode(chunk[3]).ok_or_else(|| "Attachment data is not valid base64.".to_owned())?
        };
        if pad2 && b & 0x0f != 0 || pad3 && !pad2 && c & 0x03 != 0 {
            return Err("Attachment data is not valid base64.".to_owned());
        }
        out.push((a << 2) | (b >> 4));
        if !pad2 {
            out.push((b << 4) | (c >> 2));
        }
        if !pad3 {
            out.push((c << 6) | d);
        }
    }
    if out.is_empty() || out.len() > GROUP_ATTACHMENT_MAX_BYTES {
        return Err("Attachment exceeds the 15 MB per-file limit.".to_owned());
    }
    Ok(out)
}

pub fn encode_group_attachment_base64(bytes: &[u8]) -> String {
    crate::auth::encode_base64(bytes)
}

/// Parse a download receipt, strictly decoding bounded base64 and verifying size/magic consistency.
pub fn parse_group_attachment_download_response(
    value: &Value,
) -> Result<GroupAttachmentData, String> {
    let candidate = value.get("attachment").unwrap_or(value);
    // Download names may arrive from another machine; sanitize to a safe basename before validation.
    let mut sanitized = candidate.clone();
    if let Some(object) = sanitized.as_object_mut()
        && let Some(raw) = object
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
    {
        object.insert(
            "name".to_owned(),
            Value::String(safe_group_attachment_download_name(&raw)),
        );
    }
    let manifest = parse_group_attachment_manifest(&sanitized, false)?;
    let encoded = candidate
        .get("data_base64")
        .and_then(Value::as_str)
        .ok_or_else(|| "Attachment download is missing data_base64.".to_owned())?;
    let bytes = decode_group_base64_strict(encoded)?;
    if bytes.len() as i64 != manifest.size {
        return Err("Attachment bytes did not match the declared size.".to_owned());
    }
    validate_group_attachment_bytes(&manifest.kind, &manifest.mime, &bytes)?;
    Ok(GroupAttachmentData { manifest, bytes })
}

/// Strict inbound base64 decoder used for upload test/precheck payloads.
pub fn decode_group_attachment_base64(raw: &str) -> Result<Vec<u8>, String> {
    decode_group_base64_strict(raw)
}

// ── Errors ───────────────────────────────────────────────────────────────────────────────────

/// Structured `error.data.reason` values used by the gateway's group surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupRefusalReason {
    InvalidParams,
    PermissionDenied,
    ProfileMismatch,
    RuntimeCoordinationRequired,
    RoomMembershipBusy,
    SessionBusy,
    PeerUnreachable,
    MemberHomeUnknown,
    RoomStopPending,
    RoomDisbandingRetry,
    PeerRevokeUnsupported,
    /// A reason string from a newer gateway that this client does not know. Raw text is not kept.
    Unknown,
}

impl GroupRefusalReason {
    pub fn from_wire(reason: &str) -> Option<Self> {
        Some(match reason {
            "invalid_params" => Self::InvalidParams,
            "permission_denied" => Self::PermissionDenied,
            "profile_mismatch" => Self::ProfileMismatch,
            "runtime_coordination_required" => Self::RuntimeCoordinationRequired,
            "room_membership_busy" => Self::RoomMembershipBusy,
            "session_busy" => Self::SessionBusy,
            "peer_unreachable" => Self::PeerUnreachable,
            "member_home_unknown" => Self::MemberHomeUnknown,
            "room_stop_pending" => Self::RoomStopPending,
            "room_disbanding_retry" => Self::RoomDisbandingRetry,
            "peer_revoke_unsupported" => Self::PeerRevokeUnsupported,
            _ => return None,
        })
    }

    pub fn from_wire_lenient(reason: &str) -> Self {
        Self::from_wire(reason).unwrap_or(Self::Unknown)
    }

    pub fn as_wire(self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidParams => "invalid_params",
            Self::PermissionDenied => "permission_denied",
            Self::ProfileMismatch => "profile_mismatch",
            Self::RuntimeCoordinationRequired => "runtime_coordination_required",
            Self::RoomMembershipBusy => "room_membership_busy",
            Self::SessionBusy => "session_busy",
            Self::PeerUnreachable => "peer_unreachable",
            Self::MemberHomeUnknown => "member_home_unknown",
            Self::RoomStopPending => "room_stop_pending",
            Self::RoomDisbandingRetry => "room_disbanding_retry",
            Self::PeerRevokeUnsupported => "peer_revoke_unsupported",
            Self::Unknown => return None,
        })
    }

    pub fn is_known(self) -> bool {
        self.as_wire().is_some()
    }
}

impl fmt::Display for GroupRefusalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_wire().unwrap_or("unknown"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupTransportError {
    Timeout,
    Disconnected,
    Failed,
    Other,
}

impl GroupTransportError {
    pub fn is_retryable(self) -> bool {
        !matches!(self, Self::Other)
    }
}

/// Decoded group-call failure. RPC error messages and `data.detail` are deliberately not stored,
/// so secrets or raw peer text never leak into UI/log messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupError {
    /// `-32601`: an older gateway without the `groups.*` surface.
    MethodUnavailable,
    Refused {
        code: i64,
        reason: Option<GroupRefusalReason>,
        /// True only when `error.data.admitted` is exactly JSON `false`. A code or reason alone
        /// NEVER proves that `groups.send` published nothing.
        admitted_nothing: bool,
    },
    Transport(GroupTransportError),
    /// Malformed/non-RPC failure without anything useful to classify.
    Other,
}

impl GroupError {
    pub fn from_protocol(error: &ProtocolError) -> Self {
        match error {
            ProtocolError::Rpc {
                code,
                message,
                data,
            } => decode_group_rpc_error(*code, message, data.as_ref()),
            ProtocolError::Timeout => Self::Transport(GroupTransportError::Timeout),
            ProtocolError::Disconnected(_) => Self::Transport(GroupTransportError::Disconnected),
            ProtocolError::Transport(_) => Self::Transport(GroupTransportError::Failed),
            _ => Self::Other,
        }
    }

    /// Decode one JSON-RPC `error` object (or a whole `{"error": {...}}` frame).
    pub fn from_error_value(value: &Value) -> Self {
        let error = value.get("error").unwrap_or(value);
        let Some(code) = error.get("code").and_then(Value::as_i64) else {
            return Self::Other;
        };
        let message = error.get("message").and_then(Value::as_str).unwrap_or("");
        decode_group_rpc_error(code, message, error.get("data"))
    }

    pub fn is_method_unavailable(&self) -> bool {
        matches!(self, Self::MethodUnavailable)
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, Self::Refused { .. })
    }

    pub fn is_transport(&self) -> bool {
        matches!(self, Self::Transport(_))
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            Self::MethodUnavailable => false,
            Self::Refused { .. } => false,
            Self::Transport(kind) => kind.is_retryable(),
            Self::Other => false,
        }
    }

    pub fn refusal_reason(&self) -> Option<GroupRefusalReason> {
        match self {
            Self::Refused { reason, .. } => *reason,
            _ => None,
        }
    }

    pub fn refusal_code(&self) -> Option<i64> {
        match self {
            Self::Refused { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// The only proof that a `groups.send` request did not publish a user event.
    pub fn admitted_nothing(&self) -> bool {
        matches!(
            self,
            Self::Refused {
                admitted_nothing: true,
                ..
            }
        )
    }
}

impl fmt::Display for GroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodUnavailable => {
                f.write_str("group chat methods are not available on this gateway")
            }
            Self::Refused {
                code,
                reason,
                admitted_nothing,
            } => {
                write!(f, "group request was refused ({code}")?;
                if let Some(reason) = reason {
                    write!(f, ", {reason}")?;
                }
                f.write_str(")")?;
                if *admitted_nothing {
                    f.write_str("; nothing was published")?;
                }
                Ok(())
            }
            Self::Transport(kind) => {
                let detail = match kind {
                    GroupTransportError::Timeout => "request timed out",
                    GroupTransportError::Disconnected => "connection closed",
                    GroupTransportError::Failed => "request failed",
                    GroupTransportError::Other => "transport error",
                };
                write!(f, "gateway group transport error: {detail}")
            }
            Self::Other => f.write_str("group request failed"),
        }
    }
}

impl std::error::Error for GroupError {}

fn decode_group_rpc_error(code: i64, message: &str, data: Option<&Value>) -> GroupError {
    if code == -32601 {
        return GroupError::MethodUnavailable;
    }
    let data = data.and_then(Value::as_object);
    let admitted_nothing = data
        .and_then(|data| data.get("admitted"))
        .is_some_and(|value| *value == Value::Bool(false));
    let reason = data
        .and_then(|data| data.get("reason"))
        .and_then(Value::as_str)
        .map(GroupRefusalReason::from_wire_lenient)
        .or_else(|| {
            // Older standalone answers sometimes put the bare reason code in the message. Accept
            // only an exact known token so arbitrary transport/error text is never parsed as one.
            GroupRefusalReason::from_wire(message.trim())
        });
    GroupError::Refused {
        code,
        reason,
        admitted_nothing,
    }
}

/// Decode a [`ProtocolError`] from a group RPC into [`GroupError`].
pub fn decode_group_error(error: &ProtocolError) -> GroupError {
    GroupError::from_protocol(error)
}

/// Decode a JSON-RPC error object (or a whole frame with `error`) into [`GroupError`].
pub fn decode_group_error_value(value: &Value) -> GroupError {
    GroupError::from_error_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fields_by_method(method: &str) -> &'static [&'static str] {
        match method {
            GROUPS_CAPABILITIES => &[],
            GROUPS_LIST => &["limit", "offset", "include_disbanded"],
            GROUPS_STATE => &["room_id", "include_disbanded"],
            GROUPS_LOG => &["room_id", "since_seq", "limit", "include_disbanded"],
            GROUPS_CREATE => &["room_id", "name", "members"],
            GROUPS_RENAME => &["room_id", "event_id", "name"],
            GROUPS_MEMBERS_UPDATE => &["room_id", "event_id", "expected_revision", "members"],
            GROUPS_CONTEXT => &[
                "room_id",
                "event_id",
                "purpose",
                "notes",
                "routing",
                "lead_member_id",
            ],
            GROUPS_DISBAND => &["room_id", "cancel_id"],
            GROUPS_SEND => &["room_id", "event_id", "payload"],
            GROUPS_STOP => &["room_id", "cancel_id"],
            GROUPS_CONTINUE => &["room_id", "discussion_event_id"],
            GROUPS_RETRY => &["room_id", "member_id", "task_id", "execution_generation"],
            GROUPS_DISCARD => &["room_id", "member_id", "task_id", "execution_generation"],
            GROUPS_APPROVE => &[
                "room_id",
                "member_id",
                "task_id",
                "execution_generation",
                "choice",
                "request_id",
            ],
            GROUPS_ATTACHMENT_UPLOAD => &[
                "room_id",
                "upload_id",
                "kind",
                "name",
                "mime",
                "data_base64",
            ],
            GROUPS_ATTACHMENT_DOWNLOAD => &["room_id", "event_id", "attachment_id"],
            GROUPS_PEER_REGISTER => &[
                "room_id",
                "member_id",
                "target_url",
                "target_profile",
                "grant",
                "catalog",
            ],
            GROUPS_PEER_INVITE => &[
                "room_id",
                "home_install_id",
                "authority_gateway_id",
                "authority_epoch",
                "member_id",
                "ttl_seconds",
                "status_ttl_seconds",
            ],
            GROUPS_PEER_REVOKE => &["grant"],
            _ => &[],
        }
    }

    fn assert_no_null(value: &Value) {
        match value {
            Value::Null => panic!("group params must never contain null"),
            Value::Array(items) => items.iter().for_each(assert_no_null),
            Value::Object(object) => object.values().for_each(assert_no_null),
            _ => {}
        }
    }

    fn assert_contract(method: &str, params: &Value) {
        assert!(
            GROUP_METHODS.contains(&method),
            "undeclared method {method}"
        );
        assert_no_null(params);
        let object = params.as_object().expect("params object");
        assert_eq!(object.get("profile"), Some(&json!("default")));
        let allowed: Vec<&str> = fields_by_method(method)
            .iter()
            .copied()
            .chain(["profile"])
            .collect();
        for key in object.keys() {
            assert!(
                allowed.contains(&key.as_str()),
                "{method}: field `{key}` is outside the gateway allowlist"
            );
        }
    }

    fn sample_members() -> Vec<GroupRoomMemberInput> {
        vec![
            GroupRoomMemberInput::local(
                "hermes",
                "default",
                "hermes",
                json!({"kind": "local", "profile": "default"}),
            )
            .with_display_name("Hermes"),
            GroupRoomMemberInput {
                member_id: "reviewer".to_owned(),
                profile: "other".to_owned(),
                handle: "reviewer".to_owned(),
                display_name: None,
                target: Some(
                    json!({"kind": "peer", "peer_id": "install:peer", "installation_id": "install:peer", "profile": "other", "capability_digest": "c".repeat(64)}),
                ),
            },
        ]
    }

    #[test]
    fn groups_builders_match_the_canonical_field_allowlist_and_omit_nulls() {
        let calls = vec![
            (GROUPS_CAPABILITIES, groups_capabilities_params("default")),
            (
                GROUPS_LIST,
                groups_list_params("default", None, None, false),
            ),
            (
                GROUPS_LIST,
                groups_list_params("default", Some(100), Some(200), true),
            ),
            (
                GROUPS_STATE,
                groups_state_params("default", "room-1", false),
            ),
            (GROUPS_STATE, groups_state_params("default", "room-1", true)),
            (
                GROUPS_LOG,
                groups_log_params("default", "room-1", None, None, false),
            ),
            (
                GROUPS_LOG,
                groups_log_params("default", "room-1", Some(12), Some(50), true),
            ),
            (
                GROUPS_CREATE,
                groups_create_params("default", "room-1", "Team", &sample_members()),
            ),
            (
                GROUPS_RENAME,
                groups_rename_params("default", "room-1", "rename:1", "New name"),
            ),
            (
                GROUPS_MEMBERS_UPDATE,
                groups_members_update_params(
                    "default",
                    "room-1",
                    "members:1",
                    3,
                    &sample_members(),
                ),
            ),
            (
                GROUPS_CONTEXT,
                groups_context_params(
                    "default",
                    "room-1",
                    "context:1",
                    "Ship it",
                    "notes",
                    Some(GroupRouting::Lead),
                    Some("hermes"),
                ),
            ),
            (
                GROUPS_CONTEXT,
                groups_context_params("default", "room-1", "context:2", "", "", None, None),
            ),
            (
                GROUPS_DISBAND,
                groups_disband_params("default", "room-1", None),
            ),
            (
                GROUPS_DISBAND,
                groups_disband_params("default", "room-1", Some("cancel-1")),
            ),
            (
                GROUPS_SEND,
                groups_send_params(
                    "default",
                    "room-1",
                    "event:1",
                    json!({"text": "hello", "thread_id": "thread"}),
                ),
            ),
            (GROUPS_STOP, groups_stop_params("default", "room-1", None)),
            (
                GROUPS_STOP,
                groups_stop_params("default", "room-1", Some("stop-1")),
            ),
            (
                GROUPS_CONTINUE,
                groups_continue_params("default", "room-1", "event-9"),
            ),
            (
                GROUPS_RETRY,
                groups_retry_params("default", "room-1", "reviewer", "task-1", 2),
            ),
            (
                GROUPS_DISCARD,
                groups_discard_params("default", "room-1", "reviewer", "task-1", 2),
            ),
            (
                GROUPS_APPROVE,
                groups_approve_params(
                    "default",
                    "room-1",
                    "reviewer",
                    "task-1",
                    2,
                    GroupApprovalChoice::Once,
                    "req-1",
                ),
            ),
            (
                GROUPS_ATTACHMENT_UPLOAD,
                groups_attachment_upload_params(
                    "default",
                    "room-1",
                    "upload-1",
                    "image",
                    "shot.png",
                    "image/png",
                    "iVBORw0KGgo=",
                ),
            ),
            (
                GROUPS_ATTACHMENT_DOWNLOAD,
                groups_attachment_download_params("default", "room-1", "event-1", "att-1"),
            ),
            (
                GROUPS_PEER_REGISTER,
                groups_peer_register_params(
                    "default",
                    "room-1",
                    "reviewer",
                    "https://peer.example",
                    "other",
                    "grant-token",
                    json!({"installation_id": "install:peer", "protocol_versions": [2]}),
                ),
            ),
            (
                GROUPS_PEER_INVITE,
                groups_peer_invite_params(
                    "default",
                    "room-1",
                    "install:home",
                    "install:home",
                    1,
                    "reviewer",
                    None,
                    None,
                ),
            ),
            (
                GROUPS_PEER_INVITE,
                groups_peer_invite_params(
                    "default",
                    "room-1",
                    "install:home",
                    "install:home",
                    1,
                    "reviewer",
                    Some(86400.0),
                    Some(2592000.0),
                ),
            ),
            (
                GROUPS_PEER_REVOKE,
                groups_peer_revoke_params("default", "grant-token"),
            ),
        ];

        let mut seen_methods = std::collections::HashSet::new();
        for (method, params) in &calls {
            assert_contract(method, params);
            seen_methods.insert(*method);
            match *method {
                GROUPS_LIST => {
                    let object = params.as_object().unwrap();
                    let expected_count = if params.get("limit").is_some() { 4 } else { 1 };
                    assert_eq!(object.len(), expected_count);
                }
                GROUPS_CONTEXT => {
                    let object = params.as_object().unwrap();
                    if object.contains_key("routing") {
                        assert_eq!(object.get("routing"), Some(&json!("lead")));
                        assert_eq!(object.get("lead_member_id"), Some(&json!("hermes")));
                    } else {
                        assert!(!object.contains_key("lead_member_id"));
                    }
                }
                GROUPS_SEND => {
                    assert_eq!(params["event_id"], json!("event:1"));
                    assert_eq!(
                        params["payload"],
                        json!({"text": "hello", "thread_id": "thread"})
                    );
                }
                _ => {}
            }
        }
        assert_eq!(seen_methods.len(), GROUP_METHODS.len());
        for method in GROUP_METHODS {
            assert!(
                seen_methods.contains(method),
                "missing builder test for {method}"
            );
        }
    }

    #[test]
    fn groups_builders_are_deterministic_for_retries_and_keep_profile_scope() {
        let send_a = groups_send_params(
            "team",
            "room-1",
            "event-fixed",
            json!({"text": "same message"}),
        );
        let send_b = groups_send_params(
            "team",
            "room-1",
            "event-fixed",
            json!({"text": "same message"}),
        );
        assert_eq!(send_a, send_b);
        assert_eq!(send_a["profile"], json!("team"));
        assert_eq!(send_a["event_id"], json!("event-fixed"));

        let create_a = groups_create_params("team", "room-fixed", "Room", &sample_members());
        let create_b = groups_create_params("team", "room-fixed", "Room", &sample_members());
        assert_eq!(create_a, create_b);
        assert_eq!(create_a["room_id"], json!("room-fixed"));
        assert_eq!(create_a["profile"], json!("team"));

        // Optional fields never become null, and unknown routing modes are omitted.
        let context = groups_context_params(
            " team ",
            "room-1",
            "event-1",
            "p",
            "n",
            Some(GroupRouting::Unknown),
            None,
        );
        assert_eq!(context["profile"], json!("team"));
        assert!(!context.as_object().unwrap().contains_key("routing"));
        assert!(!context.as_object().unwrap().contains_key("lead_member_id"));
    }

    #[test]
    fn profile_scope_rejects_conflicts_and_requires_an_active_profile() {
        let scoped = apply_group_profile(json!({"room_id": "room-1"}), "team").unwrap();
        assert_eq!(scoped["profile"], json!("team"));
        assert_eq!(apply_group_profile(scoped.clone(), "team").unwrap(), scoped);
        assert_eq!(
            apply_group_profile(json!({"room_id": "room-1", "profile": null}), "team").unwrap(),
            json!({"room_id": "room-1", "profile": "team"})
        );
        assert_eq!(
            apply_group_profile(json!({"profile": "other"}), "team"),
            Err(GroupProfileMismatch)
        );
        assert_eq!(
            apply_group_profile(json!({"profile": 7}), "team"),
            Err(GroupProfileMismatch)
        );
        assert_eq!(
            apply_group_profile(json!({"profile": ""}), "team"),
            Err(GroupProfileMismatch)
        );
        assert_eq!(
            apply_group_profile(json!("not-an-object"), "team"),
            Err(GroupProfileMismatch)
        );
        assert_eq!(
            apply_group_profile(json!({}), "   "),
            Err(GroupProfileMismatch)
        );
        assert_eq!(validate_group_room_profile(" team ", "team"), Ok(()));
        assert_eq!(
            validate_group_room_profile("team", "other"),
            Err(GroupProfileMismatch)
        );
        assert_eq!(
            validate_group_room_profile("", "team"),
            Err(GroupProfileMismatch)
        );
        let route = GroupRoute::new("local", "team");
        assert_eq!(
            route.scoped_params(json!({"x": 1})).unwrap()["profile"],
            json!("team")
        );
        assert!(route.scoped_params(json!({"profile": "other"})).is_err());
    }

    #[test]
    fn capabilities_decode_both_gateway_and_standalone_answers_and_tolerate_new_fields() {
        let gateway: GroupCapabilities = serde_json::from_value(json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": true,
            "authority_gateway_id": "install:canonical",
            "room_link": {"enabled": false, "reason": "canonical_driver_required"},
            "features": ["room_identity", "monotonic_log", "replayable_disband"],
            "methods": [
                "groups.capabilities", "groups.list", "groups.state", "groups.log",
                "groups.create", "groups.rename", "groups.context", "groups.disband",
                "groups.send", "groups.attachment.upload", "groups.attachment.download",
                "groups.stop", "groups.retry", "groups.discard", "groups.approve"
            ],
            "max_log_limit": 500,
            "future_field": {"nested": true}
        }))
        .unwrap();
        assert_eq!(gateway.protocol_version, 2);
        assert!(gateway.driver && gateway.persistent_process);
        assert_eq!(gateway.authority_gateway_id, "install:canonical");
        assert!(!gateway.room_link.as_ref().unwrap().enabled);
        assert_eq!(gateway.methods.as_ref().unwrap().len(), 15);
        assert!(gateway.seatable_profiles.is_none());
        assert_eq!(gateway.max_log_limit, 500);

        let standalone: GroupCapabilities = serde_json::from_value(json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": false,
            "authority_gateway_id": "install:standalone",
            "room_link": {"enabled": false, "reason": "gateway_roomlink_secret_unavailable"},
            "features": ["authority_epoch", "coordinator_fencing", "room_identity"],
            "methods": ["groups.capabilities", "groups.list", "groups.create", "groups.state"],
            "max_log_limit": 500,
            "seatable_profiles": ["default", "ops"],
            "extra_new_key": 42
        }))
        .unwrap();
        assert_eq!(
            standalone.seatable_profiles,
            Some(vec!["default".to_owned(), "ops".to_owned()])
        );
        assert_eq!(standalone.methods.as_ref().unwrap().len(), 4);
        assert_eq!(
            standalone.room_link.unwrap().reason.as_deref(),
            Some("gateway_roomlink_secret_unavailable")
        );

        // Older answer without methods/seatable_profiles remains decodable.
        let minimal: GroupCapabilities = serde_json::from_value(json!({
            "driver": false,
            "persistent_process": false,
            "features": [],
            "max_log_limit": 0
        }))
        .unwrap();
        assert!(minimal.methods.is_none());
        assert!(minimal.seatable_profiles.is_none());
        assert!(!minimal.driver);
    }

    #[test]
    fn state_room_log_and_attachment_dtos_decode_real_gateway_answers() {
        let state: GroupState = serde_json::from_value(json!({
            "room": {
                "room_id": "linked",
                "name": "Linked",
                "members": [
                    {"handle": "host", "member_id": "host", "profile": "default", "target": {"kind": "local", "profile": "default"}},
                    {"handle": "reviewer", "member_id": "reviewer", "profile": "other", "display_name": null, "target": {"kind": "peer", "peer_id": "target"}}
                ],
                "authority_gateway_id": "install:home",
                "authority_epoch": 1,
                "revision": 4,
                "updated_at": 1793978901.9691432,
                "disbanded_at": null,
                "latest_seq": 4,
                "idempotent": false,
                "newer": "ignored"
            },
            "context": {"purpose": "Review", "notes": "Keep it short", "routing": "everyone", "lead_member_id": "", "future": 1},
            "driver_status": {
                "running": true,
                "working": true,
                "blocked": false,
                "counts": {"deferred": 1, "queued": 2},
                "pending_actions": [
                    {"kind": "retry", "member_id": "reviewer", "task_id": "task-1", "execution_generation": 2},
                    {"kind": "discard", "member_id": "reviewer", "task_id": "task-2", "execution_generation": 2},
                    {"kind": "approval", "member_id": "reviewer", "task_id": "task-3", "execution_generation": 3, "request_id": "req-1",
                     "approval": {"request_id": "req-1", "prompt_id": "p-1", "command": "rm -rf /tmp/x", "description": "Remove scratch", "choices": ["once", "deny"]}},
                    {"kind": "future-action", "member_id": "reviewer", "task_id": "task-4", "execution_generation": 1}
                ],
                "member_activity": [
                    {"member_id": "host", "status": "queued", "thread_id": "thread-local"},
                    {"member_id": "reviewer", "status": "running", "thread_id": "t", "round_index": 1, "started_at": 10.5, "tool": "terminal", "progress_at": 11.0}
                ],
                "last_error": null,
                "max_rounds": 3,
                "max_continues": 5,
                "routing_modes": ["everyone", "lead", "auto"],
                "peer_routes": [{"room_id": "linked", "member_id": "reviewer", "status": "ready"}]
            },
            "change_events": true
        }))
        .unwrap();
        assert_eq!(state.room.room_id, "linked");
        assert_eq!(state.room.latest_seq, Some(4));
        assert_eq!(state.room.members.len(), 2);
        assert_eq!(state.room.members[0].display_name, "");
        assert_eq!(state.room.members[1].display_name, "");
        assert_eq!(
            state.context.as_ref().unwrap().routing,
            GroupRouting::Everyone
        );
        let driver = state.driver_status.as_ref().unwrap();
        assert_eq!(driver.counts.get("queued"), Some(&2));
        assert_eq!(driver.pending_actions.len(), 4);
        assert_eq!(
            driver.pending_actions[0].kind,
            GroupPendingActionKind::Retry
        );
        assert_eq!(
            driver.pending_actions[1].kind,
            GroupPendingActionKind::Discard
        );
        assert_eq!(
            driver.pending_actions[2].kind,
            GroupPendingActionKind::Approval
        );
        assert_eq!(
            driver.pending_actions[2].approval.as_ref().unwrap().choices,
            ["once", "deny"]
        );
        assert_eq!(
            driver.pending_actions[3].kind,
            GroupPendingActionKind::Unknown
        );
        assert_eq!(driver.member_activity.len(), 2);
        assert_eq!(driver.member_activity[1].tool.as_deref(), Some("terminal"));
        assert_eq!(driver.peer_routes[0].status, "ready");
        assert_eq!(state.change_events, Some(true));

        // State with absent optional fields (e.g. older gateway without driver status/change events).
        let minimal_state: GroupState =
            serde_json::from_value(json!({"room": {"room_id": "r", "members": []}})).unwrap();
        assert!(minimal_state.driver_status.is_none());
        assert!(minimal_state.change_events.is_none());
        assert_eq!(minimal_state.room.name, "");

        // Real log fixture shape (from the gateway contract fixtures), including absent anonymous
        // actor fields and extra event keys.
        let log: GroupLogPage = serde_json::from_value(json!({
            "events": [
                {
                    "room_id": "linked", "seq": 1, "event_id": "user:1", "kind": "message.user",
                    "actor": {"id": "desktop", "kind": "user"},
                    "authority_epoch": 1,
                    "payload": {"text": "@reviewer review this", "thread_id": "thread"},
                    "created_at": 1793978901.749407, "idempotent": false
                },
                {
                    "room_id": "linked", "seq": 2, "event_id": "m:1", "kind": "message.member",
                    "actor": {"kind": "member", "id": "reviewer", "display_name": "Reviewer", "profile": "other", "connection_id": "peer"},
                    "payload": {"text": "Done"},
                    "created_at": 1793978902.0, "newer": true
                }
            ],
            "cursor": 2,
            "latest_seq": 2,
            "has_more": false,
            "authority": {"gateway_id": "install:home", "epoch": 1}
        }))
        .unwrap();
        assert_eq!(log.events.len(), 2);
        assert!(!log.has_more);
        assert_eq!(log.events[0].actor.kind, "user");
        assert_eq!(log.events[0].actor.display_name, "");
        assert_eq!(log.events[0].payload["text"], "@reviewer review this");
        assert_eq!(log.events[1].actor.profile, "other");
        assert_eq!(log.events[1].actor.connection_id, "peer");

        let upload: GroupAttachmentUploadResult = serde_json::from_value(json!({
            "attachment_id": "att-1", "kind": "image", "name": "shot.png", "size": 12,
            "mime": "image/png", "sha256": "a".repeat(64), "state": "committed",
            "created_at": 1793978903.0, "idempotent": true, "event_id": null,
            "future": "ignored"
        }))
        .unwrap();
        assert_eq!(upload.attachment_id, "att-1");
        assert_eq!(upload.event_id, None);
        assert!(upload.idempotent);

        let download: GroupAttachmentDownloadResult = serde_json::from_value(json!({
            "attachment_id": "att-1", "kind": "image", "name": "shot.png", "size": 12,
            "mime": "image/png", "sha256": "a".repeat(64), "state": "committed",
            "created_at": 1793978903.0, "idempotent": true, "event_id": "evt-1",
            "data_base64": "iVBORw0KGgo="
        }))
        .unwrap();
        assert_eq!(download.event_id.as_deref(), Some("evt-1"));
        assert_eq!(download.data_base64, "iVBORw0KGgo=");

        let list: GroupListPage = serde_json::from_value(json!({
            "rooms": [
                {"room_id": "r1", "name": "One", "members": [], "authority_gateway_id": "gw", "authority_epoch": 1, "revision": 1, "updated_at": 1.0},
                {"room_id": "r2", "name": "Two", "members": [], "authority_gateway_id": "gw", "authority_epoch": 1, "revision": 1, "updated_at": 2.0, "disbanded_at": 3.0}
            ],
            "next_offset": 100,
            "ignored": true
        }))
        .unwrap();
        assert_eq!(list.rooms.len(), 2);
        assert_eq!(list.next_offset, Some(100));
        assert_eq!(list.rooms[1].disbanded_at, Some(3.0));

        let last_page: GroupListPage = serde_json::from_value(json!({"rooms": []})).unwrap();
        assert_eq!(last_page.next_offset, None);

        let context_result: GroupContextResult = serde_json::from_value(json!({
            "context": {"purpose": "p", "notes": "n", "routing": "lead", "lead_member_id": "host"},
            "event": {"seq": 3, "event_id": "e", "room_id": "r", "kind": "room.context_changed", "actor": {"kind": "user", "id": "u"}, "payload": {}, "created_at": 1.0}
        }))
        .unwrap();
        assert_eq!(context_result.context.routing, GroupRouting::Lead);

        let unknown_routing: GroupContext =
            serde_json::from_value(json!({"routing": "future"})).unwrap();
        assert_eq!(unknown_routing.routing, GroupRouting::Unknown);
        assert_eq!(GroupRouting::Unknown.as_wire(), None);
        assert_eq!(json!(GroupRouting::Auto), json!("auto"));

        let send_result: GroupSendResult = serde_json::from_value(json!({
            "event": {"seq": 1, "event_id": "e", "room_id": "r", "kind": "message.user", "actor": {"kind": "user", "id": "u"}, "payload": {}, "created_at": 1.0}
        }))
        .unwrap();
        assert!(send_result.accepted && send_result.driver_started);
        let disband: GroupDisbandResult = serde_json::from_value(json!({
            "tombstone": {"room_id": "r", "disbanded_at": 4.0, "idempotent": true, "history_expired": null}
        }))
        .unwrap();
        assert_eq!(disband.tombstone.room_id, "r");
        let retry: GroupRetryResult = serde_json::from_value(json!({
            "task": {"room_id": "r", "task_id": "t", "thread_id": "th", "turn_id": "tu", "status": "retried", "execution_generation": 2, "cancel_generation": 0}
        }))
        .unwrap();
        assert!(retry.retried);
        assert_eq!(retry.task.execution_generation, 2);
    }

    #[test]
    fn group_errors_decode_known_reasons_admitted_only_for_false_and_method_unavailable() {
        for (wire, reason) in [
            ("invalid_params", GroupRefusalReason::InvalidParams),
            ("permission_denied", GroupRefusalReason::PermissionDenied),
            ("profile_mismatch", GroupRefusalReason::ProfileMismatch),
            (
                "runtime_coordination_required",
                GroupRefusalReason::RuntimeCoordinationRequired,
            ),
            (
                "room_membership_busy",
                GroupRefusalReason::RoomMembershipBusy,
            ),
            ("session_busy", GroupRefusalReason::SessionBusy),
            ("peer_unreachable", GroupRefusalReason::PeerUnreachable),
            ("member_home_unknown", GroupRefusalReason::MemberHomeUnknown),
            ("room_stop_pending", GroupRefusalReason::RoomStopPending),
            (
                "room_disbanding_retry",
                GroupRefusalReason::RoomDisbandingRetry,
            ),
            (
                "peer_revoke_unsupported",
                GroupRefusalReason::PeerRevokeUnsupported,
            ),
        ] {
            let frame = json!({
                "jsonrpc": "2.0", "id": 1,
                "error": {"code": 4001, "message": "refused", "data": {"reason": wire}}
            });
            let error = decode_group_error_value(&frame);
            assert_eq!(error.refusal_reason(), Some(reason), "{wire}");
            assert_eq!(error.refusal_code(), Some(4001));
            assert!(
                !error.admitted_nothing(),
                "reason/code alone must not prove no admission: {wire}"
            );
            assert_eq!(GroupRefusalReason::from_wire(wire), Some(reason));
            assert_eq!(reason.as_wire(), Some(wire));
            assert!(reason.is_known());
            assert!(!error.is_method_unavailable());
        }

        // Unknown reason stays opaque; raw text (which might be secret) is never retained.
        let secret = "sk-super-secret-token";
        let unknown = decode_group_error_value(&json!({
            "error": {"code": 4001, "message": secret, "data": {"reason": secret, "detail": secret}}
        }));
        assert_eq!(unknown.refusal_reason(), Some(GroupRefusalReason::Unknown));
        assert!(!unknown.admitted_nothing());
        assert!(!format!("{unknown}").contains(secret));
        assert!(!format!("{unknown:?}").contains(secret));

        // `admitted: false` is the ONLY proof a send published nothing, and it must be JSON false.
        for code in [4001, 4111, 4123, 5112] {
            let admitted = decode_group_error_value(&json!({
                "error": {"code": code, "message": "invalid_params", "data": {"reason": "invalid_params", "admitted": false}}
            }));
            assert!(admitted.admitted_nothing(), "code {code}");
            assert_eq!(
                admitted.refusal_reason(),
                Some(GroupRefusalReason::InvalidParams)
            );
            let display = admitted.to_string();
            assert!(display.contains("nothing was published"));
        }
        for data in [
            json!({"reason": "invalid_params"}),
            json!({"reason": "invalid_params", "admitted": true}),
            json!({"reason": "invalid_params", "admitted": "false"}),
            json!({"reason": "invalid_params", "admitted": null}),
            json!(null),
        ] {
            let error = decode_group_error_value(&json!({
                "error": {"code": 4001, "message": "invalid_params", "data": data}
            }));
            assert!(
                !error.admitted_nothing(),
                "non-false admitted must not count: {data}"
            );
        }

        // Message fallback only accepts an exact known token (older standalone gateway).
        let message_reason = decode_group_error_value(&json!({
            "error": {"code": 4110, "message": "session_busy"}
        }));
        assert_eq!(
            message_reason.refusal_reason(),
            Some(GroupRefusalReason::SessionBusy)
        );
        assert!(!message_reason.admitted_nothing());
        let arbitrary = decode_group_error_value(&json!({
            "error": {"code": 4001, "message": "session_busy due to secret sk-token"}
        }));
        assert_eq!(arbitrary.refusal_reason(), None);

        // -32601 is its own variant even if data carries admitted:false.
        let old = decode_group_error_value(&json!({
            "error": {"code": -32601, "message": "Method not found", "data": {"admitted": false}}
        }));
        assert_eq!(old, GroupError::MethodUnavailable);
        assert!(old.is_method_unavailable());
        assert!(!old.admitted_nothing());
        assert!(!old.is_retryable());

        // ProtocolError transport mapping and RPC wrapping.
        let rpc = ProtocolError::rpc(
            4001,
            "invalid_params",
            Some(json!({"reason": "invalid_params", "admitted": false})),
        );
        let decoded = decode_group_error(&rpc);
        assert!(decoded.admitted_nothing());
        assert_eq!(
            decoded.refusal_reason(),
            Some(GroupRefusalReason::InvalidParams)
        );
        let timeout = decode_group_error(&ProtocolError::Timeout);
        assert_eq!(timeout, GroupError::Transport(GroupTransportError::Timeout));
        assert!(timeout.is_transport() && timeout.is_retryable());
        let closed = decode_group_error(&ProtocolError::Disconnected("secret".to_owned()));
        assert_eq!(
            closed,
            GroupError::Transport(GroupTransportError::Disconnected)
        );
        assert!(!format!("{closed:?}").contains("secret"));
        let failed = decode_group_error(&ProtocolError::Transport("socket sk-token".to_owned()));
        assert_eq!(failed, GroupError::Transport(GroupTransportError::Failed));
        let other = decode_group_error(&ProtocolError::Auth("token".to_owned()));
        assert_eq!(other, GroupError::Other);
        assert_eq!(
            decode_group_error_value(&json!({"not": "an error"})),
            GroupError::Other
        );
    }

    #[test]
    fn groups_changed_parses_process_wide_and_room_scoped_payloads_with_route_dedupe() {
        let scoped = GroupsChanged::from_value(&json!({
            "room_ids": ["room-a", "room-b"],
            "broadcast_id": "epoch:1",
            "extra": true
        }))
        .unwrap();
        assert!(!scoped.is_process_wide());
        assert!(scoped.touches_room("room-a"));
        assert!(scoped.touches_room("room-b"));
        assert!(!scoped.touches_room("room-c"));
        assert_eq!(scoped.broadcast_id.as_deref(), Some("epoch:1"));
        assert_eq!(
            scoped.room_ids,
            Some(vec!["room-a".to_owned(), "room-b".to_owned()])
        );

        for payload in [
            json!({}),
            json!({"broadcast_id": "epoch:2"}),
            json!({"room_ids": null, "broadcast_id": "epoch:3"}),
        ] {
            let change = GroupsChanged::from_value(&payload).unwrap();
            assert!(change.is_process_wide(), "{payload}");
            assert!(change.touches_room("anything"));
        }
        let empty = GroupsChanged::from_value(&json!({"room_ids": []})).unwrap();
        assert!(!empty.is_process_wide());
        assert!(!empty.touches_room("anything"));
        assert!(GroupsChanged::from_value(&json!({"room_ids": "not-a-list"})).is_err());

        let mut router = GroupsChangedRouter::with_limit(2);
        let local = GroupRoute::new("local", "default");
        let remote = GroupRoute::new("remote", "team");
        let first = router
            .route_payload(
                local.clone(),
                &json!({"room_ids": ["r1"], "broadcast_id": "b:1"}),
            )
            .unwrap()
            .unwrap();
        assert_eq!(first.route, local);
        assert_eq!(first.change.room_ids, Some(vec!["r1".to_owned()]));

        // Duplicate broadcast on the same route is dropped.
        assert!(
            router
                .route_payload(
                    local.clone(),
                    &json!({"room_ids": ["r1"], "broadcast_id": "b:1"})
                )
                .unwrap()
                .is_none()
        );
        // Same broadcast id on a different route belongs to that route and is kept.
        let other_route = router
            .route_payload(remote.clone(), &json!({"broadcast_id": "b:1"}))
            .unwrap()
            .unwrap();
        assert_eq!(other_route.route, remote);
        assert!(other_route.change.is_process_wide());

        // Missing broadcast_id is never deduplicated.
        let no_id = json!({"room_ids": ["r1"]});
        assert!(
            router
                .route_payload(local.clone(), &no_id)
                .unwrap()
                .is_some()
        );
        assert!(
            router
                .route_payload(local.clone(), &no_id)
                .unwrap()
                .is_some()
        );

        // Ring limit evicts the oldest id per route, allowing it to be seen again after eviction.
        assert!(
            router
                .route_payload(local.clone(), &json!({"broadcast_id": "b:2"}))
                .unwrap()
                .is_some()
        );
        assert!(
            router
                .route_payload(local.clone(), &json!({"broadcast_id": "b:3"}))
                .unwrap()
                .is_some()
        );
        assert!(
            router
                .route_payload(local.clone(), &json!({"broadcast_id": "b:1"}))
                .unwrap()
                .is_some()
        );
        assert!(
            router
                .route_payload(local.clone(), &json!({"broadcast_id": "b:1"}))
                .unwrap()
                .is_none()
        );

        // Malformed payload returns an error and doesn't record a broadcast id.
        assert!(
            router
                .route_payload(local.clone(), &json!({"room_ids": 7}))
                .is_err()
        );
        router.clear_route(&local);
        assert!(
            router
                .route_payload(local.clone(), &json!({"broadcast_id": "b:3"}))
                .unwrap()
                .is_some()
        );
        router.clear();
        assert!(
            router
                .route_payload(local, &json!({"broadcast_id": "b:3"}))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn groups_capabilities_classifier_covers_canonical_legacy_invalid_shape_and_errors() {
        // Canonical gateway / standalone answer with driver true.
        for value in [
            json!({
                "protocol_version": 2, "driver": true, "persistent_process": true,
                "features": ["room_identity"], "methods": ["groups.list"], "max_log_limit": 500
            }),
            json!({
                "protocol_version": 2, "driver": true, "persistent_process": false,
                "features": ["authority_epoch"], "methods": [], "max_log_limit": 500
            }),
            // Missing optional lists are tolerated like the upstream stringList(undefined).
            json!({"driver": true}),
        ] {
            assert_eq!(
                classify_group_capabilities(&value),
                GroupExecutionMode::Gateway,
                "unexpected mode for {value}"
            );
        }

        // Legacy Desktop-driven surface: explicit false/false and no room ownership fields.
        let legacy = json!({
            "driver": false, "persistent_process": false,
            "features": ["some_legacy_feature"], "methods": ["groups.list"]
        });
        assert_eq!(
            classify_group_capabilities(&legacy),
            GroupExecutionMode::Legacy
        );
        // Any ownership marker or a persistent process turns it into an unavailable driver.
        for owned in [
            json!({"driver": false, "persistent_process": false, "protocol_version": 0}),
            json!({"driver": false, "persistent_process": false, "protocol_version": null}),
            json!({"driver": false, "persistent_process": false, "authority_gateway_id": "x"}),
            json!({"driver": false, "persistent_process": false, "methods": ["groups.create"]}),
            json!({"driver": false, "persistent_process": false, "features": ["canonical_session_owner"]}),
            json!({"driver": false, "persistent_process": true, "features": [], "methods": []}),
        ] {
            assert_eq!(
                classify_group_capabilities(&owned),
                GroupExecutionMode::Unavailable(GroupUnavailableReason::DriverUnavailable),
                "owner shape {owned}"
            );
        }

        // Invalid shapes: non-object, wrong/missing driver, null/non-array/non-string lists.
        for invalid in [
            json!(null),
            json!("driver"),
            json!([]),
            json!({}),
            json!({"driver": "true", "persistent_process": false}),
            json!({"driver": null, "persistent_process": false}),
            json!({"driver": false}),
            json!({"driver": false, "persistent_process": null}),
            json!({"driver": true, "features": "room_identity"}),
            json!({"driver": true, "features": null}),
            json!({"driver": true, "methods": [1, 2]}),
            json!({"driver": true, "methods": {"groups.list": true}}),
        ] {
            assert_eq!(
                classify_group_capabilities(&invalid),
                GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape),
                "invalid shape {invalid}"
            );
        }

        // Error classification: -32601 is an old gateway; transport failures are unreachable;
        // a refused capability read is unreadable / driver-unavailable without exposing text.
        assert_eq!(
            classify_group_capabilities_error(&GroupError::MethodUnavailable),
            GroupExecutionMode::Unavailable(GroupUnavailableReason::GatewayTooOld)
        );
        for transport in [
            GroupTransportError::Timeout,
            GroupTransportError::Disconnected,
            GroupTransportError::Failed,
        ] {
            assert_eq!(
                classify_group_capabilities_error(&GroupError::Transport(transport)),
                GroupExecutionMode::Unavailable(GroupUnavailableReason::Unreachable)
            );
        }
        assert_eq!(
            classify_group_capabilities_error(&GroupError::Refused {
                code: 4001,
                reason: Some(GroupRefusalReason::RuntimeCoordinationRequired),
                admitted_nothing: false,
            }),
            GroupExecutionMode::Unavailable(GroupUnavailableReason::DriverUnavailable)
        );
        assert_eq!(
            classify_group_capabilities_error(&GroupError::Refused {
                code: 4001,
                reason: Some(GroupRefusalReason::PermissionDenied),
                admitted_nothing: false,
            }),
            GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape)
        );
        assert_eq!(
            classify_group_capabilities_error(&GroupError::Other),
            GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape)
        );
        assert_eq!(
            classify_group_capabilities_protocol_error(&ProtocolError::rpc(
                -32601,
                "Method not found",
                None,
            )),
            GroupExecutionMode::Unavailable(GroupUnavailableReason::GatewayTooOld)
        );
        assert_eq!(
            classify_group_capabilities_protocol_error(&ProtocolError::Timeout),
            GroupExecutionMode::Unavailable(GroupUnavailableReason::Unreachable)
        );
    }

    #[test]
    fn groups_capabilities_method_gate_and_seatable_profiles_are_checked() {
        let unknown = GroupMethods::Unknown;
        assert!(!unknown.is_known());
        assert!(!unknown.offers_method(GROUPS_LIST));
        assert!(!unknown.offers_method(GROUPS_DISCARD));
        // Unknown method list: safety actions remain offered, everything else waits for success.
        assert!(unknown.offers_safety_method(GROUPS_STOP));
        assert!(unknown.offers_safety_method(GROUPS_APPROVE));
        assert!(!unknown.offers_method(GROUPS_STOP));

        let all = GroupMethods::All;
        assert!(all.is_known());
        for method in GROUP_METHODS {
            assert!(all.offers_method(method));
            assert!(all.offers_safety_method(method));
        }

        let listed = GroupMethods::Listed(
            [GROUPS_LIST, GROUPS_DISBAND, GROUPS_STOP]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        );
        assert!(listed.offers_method(GROUPS_LIST));
        assert!(listed.offers_method(GROUPS_DISBAND));
        assert!(!listed.offers_method(GROUPS_DISCARD));
        assert!(!listed.offers_method(GROUPS_APPROVE));
        assert!(listed.offers_safety_method(GROUPS_STOP));
        // A successful explicit list that omits Deny/approve hides the safety action too.
        assert!(!listed.offers_safety_method(GROUPS_APPROVE));
        assert!(offers_group_method(&listed, GROUPS_LIST));
        assert!(offers_group_safety_method(&listed, GROUPS_STOP));

        let empty = GroupMethods::Listed(Default::default());
        assert!(!empty.offers_method(GROUPS_LIST));
        assert!(!empty.offers_safety_method(GROUPS_STOP));

        let canonical = json!({
            "protocol_version": 2, "driver": true, "persistent_process": true,
            "features": ["room_identity"], "methods": ["groups.list", "groups.create"],
            "seatable_profiles": ["default", "ops", 7, null]
        });
        let assessment = assess_group_capabilities(&canonical);
        assert_eq!(assessment.mode, GroupExecutionMode::Gateway);
        assert!(assessment.methods.offers_method(GROUPS_CREATE));
        assert!(!assessment.methods.offers_method(GROUPS_DISCARD));
        assert_eq!(
            assessment.seatable_profiles,
            Some(vec!["default".to_owned(), "ops".to_owned()])
        );
        assert_eq!(
            group_methods_for_capabilities(&json!({"driver": true})),
            GroupMethods::All
        );
        assert_eq!(
            group_methods_for_capabilities(&json!({"methods": "bad"})),
            GroupMethods::Unknown
        );
        assert_eq!(
            group_methods_for_capabilities(&json!({"methods": ["groups.list", 1]})),
            GroupMethods::Unknown
        );

        // Absent / non-array seatable_profiles means no filter; an explicit empty/invalid array
        // stays an empty filter (cautious: no profile offered).
        assert_eq!(group_seatable_profiles(&json!({"driver": true})), None);
        assert_eq!(
            group_seatable_profiles(&json!({"seatable_profiles": "default"})),
            None
        );
        assert_eq!(
            group_seatable_profiles(&json!({"seatable_profiles": null})),
            None
        );
        assert_eq!(
            group_seatable_profiles(&json!({"seatable_profiles": []})),
            Some(Vec::new())
        );
        assert_eq!(
            group_seatable_profiles(&json!({"seatable_profiles": [1, false]})),
            Some(Vec::new())
        );

        // Decoded DTO maps its methods list to the same gate.
        let dto: GroupCapabilities = serde_json::from_value(json!({
            "driver": true,
            "persistent_process": true,
            "features": ["room_identity"],
            "methods": ["groups.list", "groups.create"],
            "seatable_profiles": ["default", "ops"]
        }))
        .unwrap();
        assert_eq!(
            GroupMethods::from_capabilities(&dto),
            GroupMethods::Listed(
                [GROUPS_LIST, GROUPS_CREATE]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            )
        );
        let mut no_methods = dto.clone();
        no_methods.methods = None;
        assert_eq!(
            GroupMethods::from_capabilities(&no_methods),
            GroupMethods::All
        );

        // Failed shape classification never publishes methods/seatable.
        let invalid = assess_group_capabilities(&json!({"driver": true, "methods": null}));
        assert_eq!(
            invalid.mode,
            GroupExecutionMode::Unavailable(GroupUnavailableReason::InvalidShape)
        );
        assert_eq!(invalid.methods, GroupMethods::Unknown);
        assert_eq!(invalid.seatable_profiles, None);
    }

    #[test]
    fn groups_list_builder_and_next_offset_validation_guard_pagination() {
        let first = groups_list_params("team", Some(100), Some(0), false);
        assert_eq!(first, json!({"profile": "team", "limit": 100, "offset": 0}));
        assert!(!first.as_object().unwrap().contains_key("include_disbanded"));
        let with_disbanded = groups_list_params("team", Some(50), Some(100), true);
        assert_eq!(
            with_disbanded,
            json!({
                "profile": "team",
                "limit": 50,
                "offset": 100,
                "include_disbanded": true
            })
        );
        assert_eq!(
            groups_list_params("team", None, None, false),
            json!({"profile": "team"})
        );

        let page: GroupListPage = serde_json::from_value(json!({
            "rooms": [{
                "room_id": "r1", "name": "One", "members": [],
                "authority_gateway_id": "gw", "authority_epoch": 1,
                "revision": 1, "updated_at": 1.0
            }],
            "next_offset": 100
        }))
        .unwrap();
        assert_eq!(page.rooms.len(), 1);
        assert_eq!(page.next_offset, Some(100));
        assert!(validate_group_list_next_offset(0, page.next_offset).unwrap() == Some(100));
        assert_eq!(validate_group_list_next_offset(100, None), Ok(None));
        for bad in [Some(0), Some(-1), Some(99)] {
            assert_eq!(
                validate_group_list_next_offset(100, bad),
                Err(GroupListPaginationError::NonAdvancing),
                "bad cursor {bad:?}"
            );
        }
        assert_eq!(
            validate_group_list_next_offset(-1, Some(5)),
            Err(GroupListPaginationError::NonAdvancing)
        );
        // A non-numeric next_offset fails DTO decoding rather than being coerced into an offset.
        assert!(
            serde_json::from_value::<GroupListPage>(json!({
                "rooms": [], "next_offset": "next"
            }))
            .is_err()
        );
    }

    #[test]
    fn groups_create_roster_validation_and_builder_idempotence() {
        let seed = |profile: &str, handle: &str, display: Option<&str>| LocalGroupMemberSeed {
            profile: profile.to_owned(),
            handle: handle.to_owned(),
            display_name: display.map(str::to_owned),
        };
        let roster = build_local_group_roster(&[
            seed("default", "", Some("Hermes")),
            seed("research", "@scout", None),
        ])
        .unwrap();
        assert_eq!(roster.len(), 2);
        assert_eq!(roster[0].member_id, "default");
        assert_eq!(roster[0].profile, "default");
        assert_eq!(roster[0].handle, "default");
        assert_eq!(roster[0].display_name.as_deref(), Some("Hermes"));
        assert_eq!(
            roster[0].target.as_ref().unwrap(),
            &json!({"kind": "local", "profile": "default"})
        );
        assert_eq!(roster[1].handle, "@scout");
        assert_eq!(roster[1].display_name, None);
        assert_eq!(
            build_local_group_roster(&[
                seed("default", "default", None),
                seed("research", "", None)
            ])
            .unwrap()[1]
                .handle,
            "research"
        );

        assert_eq!(
            build_local_group_roster(&[seed("default", "default", None)]),
            Err(GroupRosterError::TooFew)
        );
        let many: Vec<_> = ["a", "b", "c", "d", "e", "f", "g"]
            .into_iter()
            .map(|name| seed(name, name, None))
            .collect();
        assert_eq!(
            build_local_group_roster(&many),
            Err(GroupRosterError::TooMany)
        );
        assert_eq!(
            build_local_group_roster(&[seed("  ", "", None), seed("research", "research", None)]),
            Err(GroupRosterError::EmptyProfile)
        );
        for reserved in ["all", "@all", "ALL", "@Everyone", "everyone"] {
            assert!(
                matches!(
                    build_local_group_roster(&[
                        seed("default", reserved, None),
                        seed("research", "research", None),
                    ]),
                    Err(GroupRosterError::ReservedHandle(_))
                ),
                "reserved handle {reserved}"
            );
        }
        for duplicate in [
            [seed("Default", "one", None), seed("default", "two", None)],
            [seed("default", "One", None), seed("research", "one", None)],
        ] {
            assert!(matches!(
                build_local_group_roster(&duplicate),
                Err(GroupRosterError::DuplicateMemberId(_) | GroupRosterError::DuplicateHandle(_))
            ));
        }
        let dup_profile = [seed("same", "one", None), seed("same", "two", None)];
        assert!(matches!(
            build_local_group_roster(&dup_profile),
            Err(GroupRosterError::DuplicateMemberId(_) | GroupRosterError::DuplicateProfile(_))
        ));

        let members = roster;
        let payload = groups_create_params("default", "room-fixed", "Release room", &members);
        assert_eq!(
            payload,
            groups_create_params("default", "room-fixed", "Release room", &members)
        );
        assert_eq!(payload["profile"], json!("default"));
        assert_eq!(payload["room_id"], json!("room-fixed"));
        assert_eq!(payload["name"], json!("Release room"));
        assert_eq!(payload["members"].as_array().unwrap().len(), 2);
        assert!(!payload.to_string().contains("null"));
        assert_eq!(payload["members"][0]["target"]["kind"], json!("local"));
    }

    fn groups_log_event(value: Value) -> GroupLogEvent {
        serde_json::from_value(value).expect("group log event fixture")
    }

    fn groups_log_fixture_user(seq: i64, id: &str, thread: Option<&str>) -> GroupLogEvent {
        let mut value =
            json!({"seq": seq, "event_id": id, "kind": "message.user", "payload": {"text": "go"}});
        if let Some(thread) = thread {
            value["payload"]["thread_id"] = json!(thread);
        }
        groups_log_event(value)
    }

    fn groups_log_fixture_turn(
        seq: i64,
        kind: &str,
        member: &str,
        discussion: &str,
        thread: Option<&str>,
        round: i64,
        extra: Value,
    ) -> GroupLogEvent {
        let mut payload = json!({
            "member_id": member,
            "discussion_event_id": discussion,
            "round_index": round,
        });
        if let Some(thread) = thread {
            payload["thread_id"] = json!(thread);
        }
        if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                payload.insert(key.clone(), value.clone());
            }
        }
        groups_log_event(json!({"seq": seq, "kind": kind, "payload": payload}))
    }

    #[test]
    fn groups_log_page_after_accepts_only_contiguous_fresh_events() {
        let message = |seq: i64| -> GroupLogEvent {
            groups_log_event(json!({
                "seq": seq,
                "kind": "message.user",
                "payload": {"text": format!("m{seq}")}
            }))
        };
        let seqs = |events: &[GroupLogEvent]| events.iter().map(|e| e.seq).collect::<Vec<_>>();

        assert_eq!(
            seqs(&group_log_page_after(2, &[message(3), message(4)]).unwrap()),
            [3, 4]
        );
        // Already-held events are skipped, matching the gateway's cursor semantics.
        assert_eq!(
            seqs(&group_log_page_after(2, &[message(2), message(3)]).unwrap()),
            [3]
        );
        assert!(group_log_page_after(2, &[]).unwrap().is_empty());

        // Gaps, duplicates, backwards and negative cursors are refused.
        assert_eq!(
            group_log_page_after(2, &[message(4)]),
            Err(GroupLogCursorError::NonContiguous)
        );
        assert_eq!(
            group_log_page_after(2, &[message(3), message(5)]),
            Err(GroupLogCursorError::NonContiguous)
        );
        assert_eq!(
            group_log_page_after(2, &[message(3), message(3)]),
            Err(GroupLogCursorError::NonContiguous)
        );
        assert_eq!(
            group_log_page_after(2, &[message(4), message(3)]),
            Err(GroupLogCursorError::NonContiguous)
        );
        assert_eq!(
            group_log_page_after(-1, &[]),
            Err(GroupLogCursorError::InvalidCursor)
        );

        assert!(group_log_should_reset(None, 0, 1, Some(1)));
        assert!(!group_log_should_reset(Some(1), 3, 1, Some(3)));
        assert!(group_log_should_reset(Some(1), 3, 2, Some(3)));
        assert!(group_log_should_reset(Some(1), 3, 1, Some(2)));
        assert!(!group_log_should_reset(Some(1), 3, 1, Some(5)));
        assert!(!group_log_should_reset(Some(1), 3, 1, None));
    }

    #[test]
    fn groups_log_status_derives_member_outcomes_and_threads() {
        let events = vec![
            groups_log_fixture_user(1, "a1", Some("A")),
            groups_log_fixture_turn(2, "turn.settled", "a", "a1", Some("A"), 0, json!({})),
            groups_log_fixture_turn(
                3,
                "turn.failed",
                "b",
                "a1",
                Some("A"),
                0,
                json!({"error": "upstream 502
stack...", "reason_code": "provider_error"}),
            ),
            groups_log_fixture_turn(4, "turn.settled", "c", "a1", Some("A"), 0, json!({})),
            groups_log_fixture_user(5, "b1", Some("B")),
        ];
        let outcomes = group_member_outcomes(&events);
        assert_eq!(
            outcomes.get("b").map(|outcome| outcome.kind),
            Some(GroupMemberOutcomeKind::Failed)
        );
        assert_eq!(
            outcomes
                .get("b")
                .and_then(|outcome| outcome.reason.as_deref()),
            Some("provider_error")
        );
        assert_eq!(
            outcomes.get("a").map(|o| o.kind),
            Some(GroupMemberOutcomeKind::Replied)
        );
        assert_eq!(group_focus_thread(&events, None).as_deref(), Some("B"));
        assert_eq!(group_focus_thread(&events, Some("A")).as_deref(), Some("A"));

        let activity = vec![GroupMemberActivity {
            member_id: "c".to_owned(),
            status: "running".to_owned(),
            thread_id: Some("A".to_owned()),
            round_index: Some(1),
            started_at: Some(10.0),
            tool: Some("terminal".to_owned()),
            progress_at: Some(55.0),
        }];
        assert_eq!(
            group_member_status("b", &activity, &outcomes),
            GroupMemberStatus::Failed {
                reason: Some("provider_error".to_owned()),
                detail: Some(
                    "upstream 502
stack..."
                        .to_owned()
                )
            }
        );
        assert!(matches!(
            group_member_status("c", &activity, &outcomes),
            GroupMemberStatus::Working { .. }
        ));
        // A newer message in thread A supersedes its older outcomes.
        let mut newer = events.clone();
        newer.push(groups_log_fixture_user(6, "a2", Some("A")));
        assert!(!group_member_outcomes(&newer).contains_key("b"));
        // Another thread's failure stays while thread B runs.
        assert_eq!(
            group_member_status(
                "b",
                &[GroupMemberActivity {
                    member_id: "a".to_owned(),
                    status: "running".to_owned(),
                    thread_id: Some("B".to_owned()),
                    round_index: Some(0),
                    ..GroupMemberActivity::default()
                }],
                &group_member_outcomes(&events),
            ),
            GroupMemberStatus::Failed {
                reason: Some("provider_error".to_owned()),
                detail: Some(
                    "upstream 502
stack..."
                        .to_owned()
                )
            }
        );
    }

    #[test]
    fn groups_log_status_derives_outcomes_failures_and_stall_threshold() {
        let events = vec![
            groups_log_fixture_user(1, "d1", None),
            groups_log_fixture_turn(
                2,
                "turn.failed",
                "ada",
                "d1",
                None,
                0,
                json!({"error": "old"}),
            ),
            groups_log_fixture_user(3, "d2", None),
            groups_log_fixture_turn(
                4,
                "turn.settled",
                "ada",
                "d2",
                None,
                0,
                json!({"passed": false}),
            ),
            groups_log_fixture_turn(
                5,
                "turn.settled",
                "linus",
                "d2",
                None,
                0,
                json!({"passed": true}),
            ),
            groups_log_fixture_turn(
                6,
                "turn.failed",
                "grace",
                "d2",
                None,
                0,
                json!({"error": "HTTP 401: bad key\nstack..."}),
            ),
            groups_log_fixture_turn(
                7,
                "turn.failed",
                "alan",
                "d2",
                None,
                0,
                json!({"error": "boom", "reason_code": "rate_limited"}),
            ),
            groups_log_fixture_turn(
                8,
                "turn.deferred",
                "scout",
                "d2",
                None,
                0,
                json!({"reason": "member_unavailable"}),
            ),
        ];
        let outcomes = group_member_outcomes(&events);
        assert_eq!(
            outcomes.get("ada").map(|o| o.kind),
            Some(GroupMemberOutcomeKind::Replied)
        );
        assert_eq!(
            outcomes.get("linus").map(|o| o.kind),
            Some(GroupMemberOutcomeKind::Passed)
        );
        assert_eq!(
            outcomes.get("grace").and_then(|o| o.reason.as_deref()),
            Some("HTTP 401: bad key")
        );
        assert_eq!(
            outcomes.get("grace").and_then(|o| o.detail.as_deref()),
            Some("HTTP 401: bad key\nstack...")
        );
        assert_eq!(
            outcomes.get("alan").and_then(|o| o.reason.as_deref()),
            Some("rate_limited")
        );
        assert_eq!(
            group_member_status("scout", &[], &outcomes),
            GroupMemberStatus::Unavailable
        );
        // A live queued/running task outranks a finished outcome.
        assert_eq!(
            group_member_status(
                "ada",
                &[GroupMemberActivity {
                    member_id: "ada".to_owned(),
                    status: "queued".to_owned(),
                    ..GroupMemberActivity::default()
                }],
                &outcomes
            ),
            GroupMemberStatus::Queued
        );

        let now = 10_000.0;
        let running = GroupMemberStatus::Working {
            started_at: Some(now - 600.0),
            last_sign_at: Some(now - 5.0),
            tool: Some("terminal".to_owned()),
        };
        let busy = group_busy_at(&running, now).unwrap();
        assert!(!busy.stalled);
        assert_eq!(busy.elapsed_s, Some(600.0));
        assert_eq!(busy.tool.as_deref(), Some("terminal"));
        let stalled = GroupMemberStatus::Working {
            started_at: Some(now - 600.0),
            last_sign_at: Some(now - GROUP_STALL_AFTER_SECONDS),
            tool: None,
        };
        assert!(group_busy_at(&stalled, now).unwrap().stalled);
        let start_only = GroupMemberStatus::Working {
            started_at: Some(now - 30.0),
            last_sign_at: Some(now - 30.0),
            tool: None,
        };
        assert!(!group_busy_at(&start_only, now).unwrap().stalled);
        assert_eq!(group_busy_at(&GroupMemberStatus::Queued, now), None);
    }

    #[test]
    fn groups_log_cycle_handoffs_and_thread_rounds_match_upstream() {
        let events = vec![
            groups_log_fixture_user(1, "d", Some("A")),
            groups_log_fixture_turn(2, "turn.settled", "ada", "d", Some("A"), 0, json!({})),
            groups_log_fixture_turn(3, "turn.settled", "linus", "d", Some("A"), 0, json!({})),
        ];
        let activity = |member: &str, status: &str, thread: Option<&str>, round: Option<i64>| {
            GroupMemberActivity {
                member_id: member.to_owned(),
                status: status.to_owned(),
                thread_id: thread.map(str::to_owned),
                round_index: round,
                ..GroupMemberActivity::default()
            }
        };
        // Older gateway without round_index: ada answered round 0 and works again -> round 2/3.
        assert_eq!(
            group_room_cycle(
                &events,
                &[activity("ada", "running", None, None)],
                Some(3),
                None,
                false
            ),
            Some(GroupRoomCycle::Working {
                round: 2,
                max_rounds: Some(3),
                members: vec!["ada".to_owned()],
            })
        );
        assert_eq!(
            group_room_cycle(
                &events,
                &[activity("grace", "running", None, None)],
                None,
                None,
                false
            ),
            Some(GroupRoomCycle::Working {
                round: 1,
                max_rounds: None,
                members: vec!["grace".to_owned()],
            })
        );
        assert_eq!(group_room_cycle(&[], &[], Some(3), None, false), None);

        let ending = |seq: i64, kind: &str, payload: Value| {
            groups_log_event(json!({"seq": seq, "kind": kind, "payload": payload}))
        };
        let to_end = |event: GroupLogEvent| {
            let mut all = events.clone();
            all.push(event);
            all
        };
        assert_eq!(
            group_room_cycle(
                &to_end(ending(
                    9,
                    "room.activity",
                    json!({"discussion_event_id": "d", "status": "settled"})
                )),
                &[],
                Some(3),
                None,
                false
            ),
            Some(GroupRoomCycle::Settled)
        );
        assert_eq!(
            group_room_cycle(
                &to_end(ending(
                    9,
                    "room.activity",
                    json!({"discussion_event_id": "d", "status": "bounded", "reason_code": "max_rounds"})
                )),
                &[],
                Some(3),
                None,
                false
            ),
            Some(GroupRoomCycle::Bounded)
        );
        assert_eq!(
            group_room_cycle(
                &to_end(ending(
                    9,
                    "room.activity",
                    json!({"discussion_event_id": "d", "status": "bounded", "reason_code": "max_messages"})
                )),
                &[],
                Some(3),
                None,
                false
            ),
            Some(GroupRoomCycle::MessageCap)
        );
        let stopped_events = to_end(ending(9, "room.stop_requested", json!({})));
        assert_eq!(
            group_room_cycle(&stopped_events, &[], Some(3), None, false),
            Some(GroupRoomCycle::StopRequested)
        );
        assert_eq!(
            group_room_cycle(&stopped_events, &[], Some(3), None, true),
            Some(GroupRoomCycle::Stopped)
        );
        let mut driver = GroupDriverStatus {
            working: false,
            counts: HashMap::from([("settled".to_owned(), 2)]),
            ..GroupDriverStatus::default()
        };
        assert!(group_stop_confirmed(Some(&driver)));
        driver.pending_actions.push(GroupPendingAction::default());
        assert!(!group_stop_confirmed(Some(&driver)));
        assert_eq!(
            group_room_cycle_from_driver(
                &stopped_events,
                Some(&GroupDriverStatus {
                    working: false,
                    counts: HashMap::from([("settled".to_owned(), 1)]),
                    ..GroupDriverStatus::default()
                }),
                None
            ),
            Some(GroupRoomCycle::Stopped)
        );

        // Thread-scoped rounds: a focused thread with running work wins, even over other threads.
        let threaded = vec![
            groups_log_fixture_user(1, "a1", Some("A")),
            groups_log_fixture_turn(2, "turn.settled", "a", "a1", Some("A"), 0, json!({})),
            groups_log_fixture_turn(3, "turn.settled", "c", "a1", Some("A"), 0, json!({})),
            groups_log_fixture_user(5, "b1", Some("B")),
        ];
        assert_eq!(
            group_room_cycle(
                &threaded,
                &[activity("c", "running", Some("A"), Some(1))],
                Some(3),
                group_focus_thread(&threaded, None).as_deref(),
                false
            ),
            Some(GroupRoomCycle::Working {
                round: 2,
                max_rounds: Some(3),
                members: vec!["c".to_owned()],
            })
        );
        let both = vec![
            activity("c", "running", Some("A"), Some(1)),
            activity("a", "running", Some("B"), Some(0)),
        ];
        assert_eq!(
            group_room_cycle(&threaded, &both, Some(3), Some("B"), false),
            Some(GroupRoomCycle::Working {
                round: 1,
                max_rounds: Some(3),
                members: vec!["a".to_owned()],
            })
        );
        let queued_focus = vec![
            activity("c", "running", Some("A"), Some(1)),
            activity("a", "queued", Some("B"), Some(0)),
        ];
        assert_eq!(
            group_room_cycle(&threaded, &queued_focus, Some(3), Some("B"), false),
            Some(GroupRoomCycle::Working {
                round: 2,
                max_rounds: Some(3),
                members: vec!["c".to_owned()],
            })
        );

        // Handoffs appear only when the mentioned teammate then took a turn in the same discussion.
        let members = vec![
            GroupRoomMember {
                member_id: "ada".to_owned(),
                handle: "ada".to_owned(),
                ..GroupRoomMember::default()
            },
            GroupRoomMember {
                member_id: "linus".to_owned(),
                handle: "linus".to_owned(),
                ..GroupRoomMember::default()
            },
            GroupRoomMember {
                member_id: "grace".to_owned(),
                handle: "grace".to_owned(),
                ..GroupRoomMember::default()
            },
        ];
        let reply = groups_log_event(json!({
            "seq": 2,
            "kind": "message.member",
            "actor": {"kind": "member", "id": "ada"},
            "payload": {"text": "Done; @linus please review. cc grace@example.com", "discussion_event_id": "d"}
        }));
        let handoff_events = vec![
            groups_log_fixture_user(1, "d", None),
            reply.clone(),
            groups_log_fixture_turn(3, "turn.settled", "linus", "d", None, 1, json!({})),
        ];
        assert_eq!(
            group_room_handoffs(&handoff_events, &members),
            vec![GroupRoomHandoff {
                after_seq: 2,
                from: "ada".to_owned(),
                to: "linus".to_owned(),
            }]
        );
        assert!(
            group_room_handoffs(&[groups_log_fixture_user(1, "d", None), reply], &members)
                .is_empty()
        );
        assert_eq!(group_room_handoffs(&handoff_events, &[]), Vec::new());
    }

    #[test]
    fn groups_send_receipt_requires_matching_event_id_and_accepted_not_false() {
        let base = json!({
            "event": {"seq": 1, "event_id": "evt-1", "kind": "message.user"},
            "client_event_id": "evt-1",
            "accepted": true,
            "driver_started": true
        });
        assert!(group_send_result_confirms("evt-1", &base));
        let mut missing_accepted = base.clone();
        missing_accepted.as_object_mut().unwrap().remove("accepted");
        assert!(group_send_result_confirms("evt-1", &missing_accepted));
        let mut wrong_id = base.clone();
        wrong_id["client_event_id"] = json!("evt-other");
        assert!(!group_send_result_confirms("evt-1", &wrong_id));
        let mut missing_id = base.clone();
        missing_id
            .as_object_mut()
            .unwrap()
            .remove("client_event_id");
        assert!(!group_send_result_confirms("evt-1", &missing_id));
        let mut refused = base.clone();
        refused["accepted"] = json!(false);
        assert!(!group_send_result_confirms("evt-1", &refused));
        assert!(!group_send_result_confirms("", &base));
        assert!(!group_send_result_confirms("evt-1", &json!("bad receipt")));
    }

    #[test]
    fn groups_send_error_proof_requires_admitted_false_or_never_left() {
        let admitted = ProtocolError::rpc(
            4001,
            "invalid_params",
            Some(json!({"reason": "invalid_params", "admitted": false})),
        );
        assert!(group_send_error_admitted_nothing(&admitted));
        assert!(group_send_error_proves_nothing_published(&admitted));
        let undecorated = ProtocolError::rpc(
            4001,
            "invalid_params",
            Some(json!({"reason": "invalid_params"})),
        );
        assert!(!group_send_error_admitted_nothing(&undecorated));
        assert!(!group_send_error_proves_nothing_published(&undecorated));
        assert!(!group_send_error_proves_nothing_published(
            &ProtocolError::Timeout
        ));
        assert!(!group_send_error_proves_nothing_published(
            &ProtocolError::Transport("socket closed after write".to_owned())
        ));
        assert!(group_send_error_proves_nothing_published(
            &ProtocolError::Disconnected("connection closed".to_owned())
        ));
        // A bare `admitted: true` is never proof that nothing was published.
        let admitted_true = ProtocolError::rpc(
            4001,
            "invalid_params",
            Some(json!({"reason": "invalid_params", "admitted": true})),
        );
        assert!(!group_send_error_proves_nothing_published(&admitted_true));
    }

    #[test]
    fn groups_stop_continue_pending() {
        // Stop confirmation requires no work, no pending actions and only finished task counts.
        let done_driver = GroupDriverStatus {
            running: false,
            working: false,
            blocked: false,
            counts: HashMap::from([
                ("settled".to_owned(), 3),
                ("cancelled".to_owned(), 1),
                ("failed".to_owned(), 0),
                ("queued".to_owned(), 0),
            ]),
            ..GroupDriverStatus::default()
        };
        assert!(group_stop_confirmed(Some(&done_driver)));
        assert!(!group_stop_confirmed(None));
        let mut working = done_driver.clone();
        working.working = true;
        assert!(!group_stop_confirmed(Some(&working)));
        let mut pending = done_driver.clone();
        pending.pending_actions.push(GroupPendingAction::default());
        assert!(!group_stop_confirmed(Some(&pending)));
        let mut unfinished = done_driver.clone();
        unfinished.counts.insert("queued".to_owned(), 1);
        assert!(!group_stop_confirmed(Some(&unfinished)));
        let mut active = done_driver.clone();
        active.member_activity.push(GroupMemberActivity::default());
        assert!(!group_stop_confirmed(Some(&active)));

        let log_event = |value: Value| -> GroupLogEvent { serde_json::from_value(value).unwrap() };
        let bounded = vec![
            log_event(
                json!({"seq": 1, "kind": "message.user", "payload": {"text": "go"}, "event_id": "discuss"}),
            ),
            log_event(
                json!({"seq": 2, "kind": "room.activity", "payload": {"discussion_event_id": "discuss", "status": "bounded", "reason_code": "max_rounds"}}),
            ),
        ];
        let driver = GroupDriverStatus {
            max_continues: Some(2),
            ..GroupDriverStatus::default()
        };
        assert_eq!(
            groups_continue_discussion(&bounded, Some(&driver)).as_deref(),
            Some("discuss")
        );
        let mut no_budget = driver.clone();
        no_budget.max_continues = Some(0);
        assert_eq!(groups_continue_discussion(&bounded, Some(&no_budget)), None);
        let capped = vec![
            bounded[0].clone(),
            log_event(
                json!({"seq": 2, "kind": "room.activity", "payload": {"discussion_event_id": "discuss", "status": "bounded", "reason_code": "max_messages"}}),
            ),
        ];
        assert_eq!(groups_continue_discussion(&capped, Some(&driver)), None);
        let mut continued = bounded.clone();
        continued.push(log_event(json!({"seq": 3, "kind": "room.continued", "payload": {"discussion_event_id": "discuss"}})));
        assert_eq!(groups_continue_discussion(&continued, Some(&driver)), None);
        let mut re_bounded = continued.clone();
        re_bounded.push(log_event(json!({"seq": 4, "kind": "room.activity", "payload": {"discussion_event_id": "discuss", "status": "bounded", "reason_code": "max_rounds"}})));
        assert_eq!(
            groups_continue_discussion(&re_bounded, Some(&driver)).as_deref(),
            Some("discuss")
        );
        let mut one_budget = driver.clone();
        one_budget.max_continues = Some(1);
        assert_eq!(
            groups_continue_discussion(&re_bounded, Some(&one_budget)),
            None
        );

        let roster: Vec<GroupRoomMember> = serde_json::from_value(json!([
            {"member_id": "local", "profile": "team", "target": {"kind": "local", "profile": "team"}},
            {"member_id": "other", "profile": "other", "target": {"kind": "local", "profile": "other"}},
            {"member_id": "peer", "profile": "peer", "target": {"kind": "peer", "peer_id": "p"}}
        ]))
        .unwrap();
        let all = GroupMethods::All;
        let unknown = GroupMethods::Unknown;
        let retry_action: GroupPendingAction = serde_json::from_value(json!({
            "kind": "retry", "member_id": "local", "task_id": "t1", "execution_generation": 2
        }))
        .unwrap();
        assert!(group_pending_action_controls(&retry_action, &roster, "team", &all).retry);
        assert!(!group_pending_action_controls(&retry_action, &roster, "team", &unknown).retry);

        let discard = |member: &str| -> GroupPendingAction {
            serde_json::from_value(json!({
                "kind": "discard", "member_id": member, "task_id": "t2", "execution_generation": 2
            }))
            .unwrap()
        };
        let local = group_pending_action_controls(&discard("local"), &roster, "team", &all);
        assert!(local.discard && !local.retry);
        // Another local profile only gets Retry, never Discard.
        let other = group_pending_action_controls(&discard("other"), &roster, "team", &all);
        assert!(!other.discard && other.retry);
        // A peer follows the gateway's offered action.
        let peer = group_pending_action_controls(&discard("peer"), &roster, "team", &all);
        assert!(peer.discard && !peer.retry);
        let unknown_member =
            group_pending_action_controls(&discard("missing"), &roster, "team", &all);
        assert!(!unknown_member.discard && unknown_member.retry);

        let approval_value = |approval: Value, request_id: Option<&str>| -> GroupPendingAction {
            serde_json::from_value(json!({
                "kind": "approval",
                "member_id": "local",
                "task_id": "t3",
                "execution_generation": 3,
                "request_id": request_id,
                "approval": approval
            }))
            .unwrap()
        };
        let command = approval_value(
            json!({
                "request_id": "req-1",
                "command": "rm -rf /tmp/x",
                "description": "Remove scratch",
                "choices": ["once", "deny", "future"]
            }),
            Some("req-1"),
        );
        assert_eq!(
            group_approval_choices(&command),
            vec![GroupApprovalChoice::Once, GroupApprovalChoice::Deny]
        );
        assert_eq!(group_approval_request_id(&command), Some("req-1"));
        let controls = group_pending_action_controls(&command, &roster, "team", &all);
        assert!(controls.approve_once && controls.deny && !controls.refresh_approval);
        // Unknown methods leave only safe Deny; Allow waits for confirmed support.
        let controls = group_pending_action_controls(&command, &roster, "team", &unknown);
        assert!(!controls.approve_once && controls.deny && !controls.refresh_approval);
        let listed_no_approve = GroupMethods::Listed(
            ["groups.stop".to_owned(), "groups.retry".to_owned()]
                .into_iter()
                .collect(),
        );
        let controls = group_pending_action_controls(&command, &roster, "team", &listed_no_approve);
        assert!(!controls.approve_once && !controls.deny);

        let plugin_label = approval_value(
            json!({
                "request_id": "req-2",
                "description": "terminal (plugin approval rule)",
                "choices": ["once", "deny"]
            }),
            Some("req-2"),
        );
        assert!(group_pending_action_controls(&plugin_label, &roster, "team", &all).approve_once);
        let opaque = approval_value(
            json!({
                "request_id": "req-3",
                "description": "Run something opaque",
                "choices": ["once", "deny"]
            }),
            Some("req-3"),
        );
        let controls = group_pending_action_controls(&opaque, &roster, "team", &all);
        assert!(!controls.approve_once && controls.deny && controls.refresh_approval);
        let mismatched = approval_value(
            json!({
                "request_id": "req-other",
                "command": "cargo test",
                "choices": ["once", "deny"]
            }),
            Some("req-4"),
        );
        assert_eq!(group_approval_request_id(&mismatched), None);
        let controls = group_pending_action_controls(&mismatched, &roster, "team", &all);
        assert!(!controls.approve_once && !controls.deny && controls.refresh_approval);
        let no_choices = approval_value(
            json!({"request_id": "req-5", "command": "cargo test"}),
            Some("req-5"),
        );
        let controls = group_pending_action_controls(&no_choices, &roster, "team", &all);
        assert!(!controls.approve_once && !controls.deny);

        let peer_error = ProtocolError::rpc(
            4001,
            "peer_unreachable",
            Some(
                json!({"reason": "peer_unreachable", "detail": "peer build is too old to confirm"}),
            ),
        );
        assert!(group_error_mentions_outdated_peer(&peer_error));
        let plain_peer_error = ProtocolError::rpc(
            4001,
            "peer_unreachable",
            Some(json!({"reason": "peer_unreachable", "detail": "connection refused"})),
        );
        assert!(!group_error_mentions_outdated_peer(&plain_peer_error));
    }

    #[test]
    fn groups_members_settings_disband() {
        // Membership updates are fenced on the room revision and carry exact member descriptors.
        let members = sample_members();
        let update = groups_members_update_params(" default ", "room-1", "members:1", 7, &members);
        assert_contract(GROUPS_MEMBERS_UPDATE, &update);
        assert_eq!(update["profile"], "default");
        assert_eq!(update["room_id"], "room-1");
        assert_eq!(update["event_id"], "members:1");
        assert_eq!(update["expected_revision"], 7);
        assert_eq!(update["members"].as_array().unwrap().len(), 2);
        assert_eq!(update["members"][0]["member_id"], "hermes");
        assert_eq!(update["members"][0]["display_name"], "Hermes");
        assert_eq!(
            update["members"][0]["target"],
            json!({"kind": "local", "profile": "default"})
        );
        assert!(update["members"][1].get("display_name").is_none());
        assert_eq!(update["members"][1]["target"]["kind"], "peer");
        // The same selection and revision produces an identical retry body.
        assert_eq!(
            update,
            groups_members_update_params("default", "room-1", "members:1", 7, &members)
        );

        // Room settings always send purpose/notes and omit unchanged routing/lead fields.
        let context = groups_context_params(
            "default",
            "room-1",
            "context:1",
            "Ship it",
            "shared notes",
            Some(GroupRouting::Lead),
            Some("hermes"),
        );
        assert_contract(GROUPS_CONTEXT, &context);
        assert_eq!(context["purpose"], "Ship it");
        assert_eq!(context["notes"], "shared notes");
        assert_eq!(context["routing"], "lead");
        assert_eq!(context["lead_member_id"], "hermes");
        let unchanged = groups_context_params("default", "room-1", "context:2", "", "", None, None);
        assert_contract(GROUPS_CONTEXT, &unchanged);
        assert_eq!(unchanged["purpose"], "");
        assert_eq!(unchanged["notes"], "");
        assert!(unchanged.get("routing").is_none());
        assert!(unchanged.get("lead_member_id").is_none());
        for routing in [
            GroupRouting::Everyone,
            GroupRouting::Lead,
            GroupRouting::Auto,
        ] {
            let params = groups_context_params(
                "default",
                "room-1",
                "context:3",
                "",
                "",
                Some(routing),
                None,
            );
            assert_contract(GROUPS_CONTEXT, &params);
            assert_eq!(params["routing"], routing.as_wire().unwrap());
        }
        let unknown_routing = groups_context_params(
            "default",
            "room-1",
            "context:4",
            "",
            "",
            Some(GroupRouting::Unknown),
            None,
        );
        assert_contract(GROUPS_CONTEXT, &unknown_routing);
        assert!(unknown_routing.get("routing").is_none());

        // Rename and disband keep their canonical field sets and optional cancel_id.
        let rename = groups_rename_params("default", "room-1", "rename:1", "Renamed");
        assert_contract(GROUPS_RENAME, &rename);
        assert_eq!(rename["name"], "Renamed");
        let disband = groups_disband_params("default", "room-1", None);
        assert_contract(GROUPS_DISBAND, &disband);
        assert!(disband.get("cancel_id").is_none());
        let disband_cancel = groups_disband_params("default", "room-1", Some("cancel-1"));
        assert_contract(GROUPS_DISBAND, &disband_cancel);
        assert_eq!(disband_cancel["cancel_id"], "cancel-1");

        // Local roster validation keeps 2..=6 unique, non-reserved profiles.
        let seed = |profile: &str| LocalGroupMemberSeed {
            profile: profile.to_owned(),
            handle: profile.to_owned(),
            display_name: None,
        };
        assert_eq!(
            build_local_group_roster(&[seed("a")]),
            Err(GroupRosterError::TooFew)
        );
        assert_eq!(
            build_local_group_roster(&(0..7).map(|i| seed(&format!("p{i}"))).collect::<Vec<_>>()),
            Err(GroupRosterError::TooMany)
        );
        assert_eq!(
            build_local_group_roster(&[seed("a"), seed("b"), seed("a")]),
            Err(GroupRosterError::DuplicateMemberId("a".to_owned()))
        );
        let reserved = LocalGroupMemberSeed {
            profile: "default".to_owned(),
            handle: "@all".to_owned(),
            display_name: None,
        };
        assert_eq!(
            build_local_group_roster(&[reserved, seed("b")]),
            Err(GroupRosterError::ReservedHandle("@all".to_owned()))
        );
        let roster = build_local_group_roster(&[
            LocalGroupMemberSeed {
                profile: "team".to_owned(),
                handle: "".to_owned(),
                display_name: Some(" Team ".to_owned()),
            },
            seed("ops"),
        ])
        .unwrap();
        assert_eq!(roster[0].handle, "team");
        assert_eq!(roster[0].display_name.as_deref(), Some("Team"));
        assert_eq!(
            roster[0].target,
            Some(json!({"kind": "local", "profile": "team"}))
        );

        // Typed refusal reasons and tombstone DTO decode without keeping arbitrary payload text.
        for (wire, expected) in [
            (
                "room_membership_busy",
                GroupRefusalReason::RoomMembershipBusy,
            ),
            ("peer_unreachable", GroupRefusalReason::PeerUnreachable),
            ("member_home_unknown", GroupRefusalReason::MemberHomeUnknown),
            ("room_stop_pending", GroupRefusalReason::RoomStopPending),
            (
                "room_disbanding_retry",
                GroupRefusalReason::RoomDisbandingRetry,
            ),
            (
                "peer_revoke_unsupported",
                GroupRefusalReason::PeerRevokeUnsupported,
            ),
            (
                "runtime_coordination_required",
                GroupRefusalReason::RuntimeCoordinationRequired,
            ),
        ] {
            let error = ProtocolError::Rpc {
                code: 4001,
                message: "secret raw message".to_owned(),
                data: Some(json!({"reason": wire, "detail": "token=secret-detail"})),
            };
            assert_eq!(
                decode_group_error(&error),
                GroupError::Refused {
                    code: 4001,
                    reason: Some(expected),
                    admitted_nothing: false,
                }
            );
            assert!(!decode_group_error(&error).to_string().contains("secret"));
        }
        let unknown = ProtocolError::Rpc {
            code: 4001,
            message: "future".to_owned(),
            data: Some(json!({"reason": "future_reason"})),
        };
        assert_eq!(
            decode_group_error(&unknown),
            GroupError::Refused {
                code: 4001,
                reason: Some(GroupRefusalReason::Unknown),
                admitted_nothing: false,
            }
        );
        let missing_method = decode_group_error(&ProtocolError::Rpc {
            code: -32601,
            message: "Method not found".to_owned(),
            data: None,
        });
        assert_eq!(missing_method, GroupError::MethodUnavailable);
        let result: GroupDisbandResult = serde_json::from_value(json!({
            "tombstone": {"room_id": "room-1", "disbanded_at": 42.5, "idempotent": true}
        }))
        .unwrap();
        assert_eq!(result.tombstone.room_id, "room-1");
        assert_eq!(result.tombstone.disbanded_at, 42.5);
        assert!(result.tombstone.idempotent);
        let state: GroupState = serde_json::from_value(json!({
            "room": {
                "room_id": "room-1",
                "name": "Renamed",
                "members": [
                    {"member_id": "hermes", "profile": "default", "handle": "hermes", "display_name": "Hermes"},
                    {"member_id": "peer", "profile": "ops", "handle": "peer", "target": {"kind": "peer", "peer_id": "p"}}
                ],
                "authority_gateway_id": "install:test",
                "authority_epoch": 1,
                "revision": 4,
                "updated_at": 100.0
            },
            "context": {"purpose": "P", "notes": "N", "routing": "lead", "lead_member_id": "hermes"}
        }))
        .unwrap();
        assert_eq!(state.room.revision, 4);
        assert_eq!(state.room.members.len(), 2);
        assert_eq!(state.context.unwrap().routing, GroupRouting::Lead);
    }

    #[test]
    fn groups_attachments() {
        let png = decode_group_attachment_base64("iVBORw0KGgo=").unwrap();
        assert_eq!(sniff_group_attachment_mime(&png), "image/png");
        assert_eq!(group_attachment_kind_for_mime("image/png"), "image");
        assert_eq!(group_attachment_kind_for_mime("application/pdf"), "pdf");
        assert_eq!(group_attachment_kind_for_mime("text/plain"), "file");
        assert_eq!(group_attachment_mime_for_name("photo.PNG"), "image/png");
        assert_eq!(group_attachment_mime_for_name("doc.pdf"), "application/pdf");
        assert_eq!(
            group_attachment_mime_for_name("archive.bin"),
            "application/octet-stream"
        );

        let jpeg = [0xff, 0xd8, 0xff, 0xe0];
        let pdf = b"%PDF-1.4\n";
        let text = b"hello";
        assert!(validate_group_attachment_bytes("image", "image/png", &png).is_ok());
        assert!(validate_group_attachment_bytes("image", "image/jpeg", &jpeg).is_ok());
        assert!(validate_group_attachment_bytes("pdf", "application/pdf", pdf).is_ok());
        assert!(validate_group_attachment_bytes("file", "text/plain", text).is_ok());
        assert!(
            validate_group_attachment_bytes("file", "application/octet-stream", &[0, 1, 2, 3])
                .is_ok()
        );
        assert!(validate_group_attachment_bytes("image", "image/jpeg", &png).is_err());
        assert!(validate_group_attachment_bytes("pdf", "application/pdf", &png).is_err());
        assert!(validate_group_attachment_bytes("file", "image/png", &png).is_err());
        assert!(validate_group_attachment_bytes("file", "text/html", b"<b>x</b>").is_err());
        assert!(
            validate_group_attachment_bytes("file", "application/octet-stream", b"plain text")
                .is_ok()
        );
        assert!(validate_group_attachment_bytes("file", "text/plain", &[0xff]).is_err());
        assert!(validate_group_attachment_bytes("image", "image/png", &[]).is_err());
        assert!(
            validate_group_attachment_bytes(
                "image",
                "image/png",
                &vec![0u8; GROUP_ATTACHMENT_MAX_BYTES + 1]
            )
            .is_err()
        );

        assert_eq!(
            validate_group_attachment_name("  shot.png  ").unwrap(),
            "shot.png"
        );
        for bad in [
            "",
            ".",
            "..",
            "a/b.png",
            "a\\b.png",
            "bad\nname",
            "x".repeat(256).as_str(),
        ] {
            assert!(
                validate_group_attachment_name(bad).is_err(),
                "accepted {bad:?}"
            );
        }
        assert_eq!(
            safe_group_attachment_download_name("../../secret/evil\x01.txt"),
            "evil_.txt"
        );
        assert_eq!(safe_group_attachment_download_name(".."), "attachment");
        assert_eq!(
            safe_group_attachment_download_name("C:\\temp\\a..b.pdf"),
            "a_b.pdf"
        );
        assert!(normalize_group_attachment_mime(" IMAGE/PNG ").unwrap() == "image/png");
        assert!(normalize_group_attachment_mime("bad").is_err());
        assert!(normalize_group_attachment_mime("image/").is_err());

        let manifest = GroupAttachmentManifest {
            attachment_id: "att_0123456789abcdef0123456789abcdef".to_owned(),
            kind: "image".to_owned(),
            name: "shot.png".to_owned(),
            mime: "image/png".to_owned(),
            size: 8,
        };
        assert!(validate_group_attachment_manifest(&manifest).is_ok());
        let serialized = serde_json::to_value(&manifest).unwrap();
        let keys: std::collections::BTreeSet<&str> = serialized
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            ["attachment_id", "kind", "mime", "name", "size"]
                .into_iter()
                .collect()
        );
        let mut bad_manifest = manifest.clone();
        bad_manifest.kind = "pdf".to_owned();
        assert!(validate_group_attachment_manifest(&bad_manifest).is_err());
        bad_manifest = manifest.clone();
        bad_manifest.size = 0;
        assert!(validate_group_attachment_manifest(&bad_manifest).is_err());
        bad_manifest = manifest.clone();
        bad_manifest.name = "../shot.png".to_owned();
        assert!(validate_group_attachment_manifest(&bad_manifest).is_err());
        let mut many = Vec::new();
        for index in 0..=GROUP_ATTACHMENTS_PER_MESSAGE_MAX {
            let mut entry = manifest.clone();
            entry.attachment_id = format!("att-{index}");
            many.push(entry);
        }
        assert!(validate_group_attachment_manifests(&many).is_err());
        let mut duplicate = manifest.clone();
        duplicate.name = "copy.png".to_owned();
        assert!(validate_group_attachment_manifests(&[manifest.clone(), duplicate]).is_err());
        let mut huge = manifest.clone();
        huge.size = (GROUP_ATTACHMENT_MAX_BYTES - 1) as i64;
        let mut huge2 = huge.clone();
        huge2.attachment_id = "att-2".to_owned();
        huge2.name = "two.bin".to_owned();
        huge2.kind = "file".to_owned();
        huge2.mime = "application/octet-stream".to_owned();
        huge.kind = "file".to_owned();
        huge.mime = "application/octet-stream".to_owned();
        huge.name = "one.bin".to_owned();
        assert!(validate_group_attachment_manifests(&[huge, huge2]).is_err());

        // Upload receipts drop storage metadata/paths and keep only the five manifest fields.
        let upload = parse_group_attachment_upload_response(&json!({
            "attachment_id": manifest.attachment_id,
            "kind": "image", "name": "shot.png", "mime": "image/png", "size": 8,
            "sha256": "a".repeat(64), "state": "committed", "object_key": "/private/store/key",
            "storage_path": "/srv/private/blob", "created_at": 1.0, "idempotent": true
        }))
        .unwrap();
        assert_eq!(upload, manifest);
        let upload_with_extra_in_strict = parse_group_attachment_manifest(
            &json!({
                "attachment_id": manifest.attachment_id,
                "kind": "image", "name": "shot.png", "mime": "image/png", "size": 8,
                "state": "committed"
            }),
            true,
        );
        assert!(upload_with_extra_in_strict.is_err());

        let download = parse_group_attachment_download_response(&json!({
            "attachment_id": manifest.attachment_id,
            "kind": "image", "name": "shot.png", "mime": "image/png", "size": 8,
            "sha256": "a".repeat(64), "state": "committed", "object_key": "/private/key",
            "data_base64": "iVBORw0KGgo="
        }))
        .unwrap();
        assert_eq!(download.manifest, manifest);
        assert_eq!(download.bytes, png);
        let mut wrong_size = json!({
            "attachment_id": manifest.attachment_id,
            "kind": "image", "name": "shot.png", "mime": "image/png", "size": 9,
            "data_base64": "iVBORw0KGgo="
        });
        assert!(parse_group_attachment_download_response(&wrong_size).is_err());
        wrong_size["size"] = json!(8);
        wrong_size["mime"] = json!("image/jpeg");
        assert!(parse_group_attachment_download_response(&wrong_size).is_err());
        wrong_size["mime"] = json!("image/png");
        wrong_size["data_base64"] = json!("data:image/png;base64,iVBORw0KGgo=");
        assert!(parse_group_attachment_download_response(&wrong_size).is_err());
        wrong_size["data_base64"] = json!("iVBORw0KGgo");
        assert!(parse_group_attachment_download_response(&wrong_size).is_err());
        wrong_size["data_base64"] = json!("iVBORw0K Ggo=");
        assert!(parse_group_attachment_download_response(&wrong_size).is_err());

        let upload_params = groups_attachment_upload_params(
            "default",
            "room-1",
            "upload-1",
            "image",
            "shot.png",
            "image/png",
            "iVBORw0KGgo=",
        );
        assert_contract(GROUPS_ATTACHMENT_UPLOAD, &upload_params);
        assert_eq!(upload_params["upload_id"], "upload-1");
        assert_eq!(upload_params["data_base64"], "iVBORw0KGgo=");
        let download_params =
            groups_attachment_download_params("default", "room-1", "event-1", "att-1");
        assert_contract(GROUPS_ATTACHMENT_DOWNLOAD, &download_params);
        assert_eq!(download_params["event_id"], "event-1");
        assert_eq!(download_params["attachment_id"], "att-1");
    }
}
