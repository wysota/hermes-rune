//! Hermes gateway protocol client, endpoint discovery and transcript reduction.
//!
//! This crate contains no UI code. It speaks the gateway's JSON-RPC-over-WebSocket protocol,
//! resolves local attach tickets and remote endpoints, and reduces gateway events/history into a
//! plain timeline that the Rune app renders.

#![forbid(unsafe_code)]

pub mod attach;
pub mod auth;
pub mod client;
pub mod cloud_auth;
pub mod device_exec;
pub mod error;
pub mod groups;
pub mod hermes_config;
pub mod host_terminal;
pub mod host_terminal_session;
pub mod markers;
pub mod model;
mod notice;
pub mod oauth;
pub mod operations;
pub mod plugin_requests;
pub mod prompt_suggestion;
pub mod registry;
pub mod requests;
pub mod server_requests;
pub mod session_archive;
pub mod session_pin;
pub mod timeline;
pub mod user_device;
pub mod workspace_files;

pub use attach::{
    Endpoint, GatewayTarget, LocalGatewayAccess, attach_local, normalize_remote_headers,
    redact_url, resolve_remote, resolve_remote_with_headers, resolve_target,
};
pub use auth::{
    AuthProvider, CredentialKind, OAuthTokens, RemoteAuthInfo, RemoteSession, base64_data_url,
    decode_data_url, encode_base64, encode_path_segment, fetch_external_media, http_base,
    import_hermes_session, import_hermes_session_with_headers, import_session_from_cookie_db,
    import_session_from_cookie_db_with_headers, list_local_gateway_sessions, list_remote_sessions,
    list_remote_sessions_for_profile, list_remote_sessions_for_profile_with_headers,
    mint_local_native_ticket, oauth_session_from_tokens, oauth_session_from_tokens_with_headers,
    probe_remote_auth, probe_remote_auth_with_headers, profile_rest_request, read_gateway_media,
    read_gateway_media_for, search_gateway_sessions, search_remote_sessions,
    search_remote_sessions_for_profile, sign_in_remote, sign_in_remote_with_provider,
    sign_in_remote_with_provider_with_headers,
};
pub use client::{
    Connection, DEFAULT_REQUEST_TIMEOUT, GatewayClient, Notice, WS_CLOSE_GATEWAY_LOST,
    WS_CLOSE_GATEWAY_UNAVAILABLE, is_relay_gateway_close_code,
};
pub use cloud_auth::{
    CLOUD_REGION_CONFIG_ENV, CLOUD_REGION_CONFIG_FILE_ENV, CLOUD_REGION_PORTAL_PATH,
    CloudRegionDirectory, CloudRegionEndpoint, CloudRegionKind, PORTAL_ACCESS_TOKEN_TYPE,
    PORTAL_CLIENT_ID, PORTAL_TOKEN_EXCHANGE_GRANT, exchange_portal_token_for_agent,
    fetch_cloud_regions_from_portal, load_cloud_regions_config,
    map_cloud_tokens_to_gateway_session, parse_cloud_regions_config, validate_cloud_region_url,
};
pub use error::ProtocolError;
pub use groups::{
    GROUP_ATTACHMENT_MAX_BYTES, GROUP_ATTACHMENT_MIME_MAX_CHARS, GROUP_ATTACHMENT_NAME_MAX_CHARS,
    GROUP_ATTACHMENTS_PER_MESSAGE_MAX, GROUP_MESSAGE_ATTACHMENTS_MAX_BYTES, GROUP_METHODS,
    GROUP_STALL_AFTER_SECONDS, GROUPS_APPROVE, GROUPS_ATTACHMENT_DOWNLOAD,
    GROUPS_ATTACHMENT_UPLOAD, GROUPS_CAPABILITIES, GROUPS_CONTEXT, GROUPS_CONTINUE, GROUPS_CREATE,
    GROUPS_DISBAND, GROUPS_DISCARD, GROUPS_LIST, GROUPS_LOG, GROUPS_MEMBERS_UPDATE,
    GROUPS_PEER_INVITE, GROUPS_PEER_REGISTER, GROUPS_PEER_REVOKE, GROUPS_RENAME, GROUPS_RETRY,
    GROUPS_SEND, GROUPS_STATE, GROUPS_STOP, GroupApprovalChoice, GroupApprovalPreview,
    GroupApproveResult, GroupAttachment, GroupAttachmentBytes, GroupAttachmentData,
    GroupAttachmentDownloadResult, GroupAttachmentManifest, GroupAttachmentUploadResult,
    GroupBusyStatus, GroupCapabilities, GroupCapabilitiesAssessment, GroupContext,
    GroupContextResult, GroupContinueResult, GroupDisbandResult, GroupDiscardResult,
    GroupDriverStatus, GroupError, GroupExecutionMode, GroupListPage, GroupListPaginationError,
    GroupLogActor, GroupLogCursorError, GroupLogEvent, GroupLogPage, GroupMemberActivity,
    GroupMemberOutcome, GroupMemberOutcomeKind, GroupMemberStatus, GroupMethods,
    GroupPeerRouteStatus, GroupPendingAction, GroupPendingActionControls, GroupPendingActionKind,
    GroupProfileMismatch, GroupRefusalReason, GroupRetryResult, GroupRoom, GroupRoomCycle,
    GroupRoomEndpoint, GroupRoomHandoff, GroupRoomLink, GroupRoomMember, GroupRoomMemberInput,
    GroupRoomResult, GroupRosterError, GroupRoute, GroupRouting, GroupSendResult, GroupState,
    GroupStopResult, GroupTaskReceipt, GroupTombstone, GroupTransportError, GroupUnavailableReason,
    GroupsChanged, GroupsChangedRouter, LocalGroupMemberSeed, RoutedGroupsChanged,
    apply_group_profile, assess_group_capabilities, build_local_group_roster,
    classify_group_capabilities, classify_group_capabilities_error,
    classify_group_capabilities_protocol_error, decode_group_attachment_base64, decode_group_error,
    decode_group_error_value, encode_group_attachment_base64, group_approval_choices,
    group_approval_request_id, group_attachment_kind_for_mime, group_attachment_mime_for_name,
    group_busy_at, group_error_mentions_outdated_peer, group_focus_thread, group_is_busy_status,
    group_log_page_after, group_log_should_reset, group_member_outcomes, group_member_status,
    group_methods_for_capabilities, group_pending_action_controls, group_room_cycle,
    group_room_cycle_from_driver, group_room_handoffs, group_seatable_profiles,
    group_send_error_admitted_nothing, group_send_error_proves_nothing_published,
    group_send_receipt_confirms, group_send_result_confirms, group_stop_confirmed,
    group_thread_discussions, groups_approve_params, groups_attachment_download_params,
    groups_attachment_upload_params, groups_capabilities_params, groups_context_params,
    groups_continue_discussion, groups_continue_params, groups_create_params,
    groups_disband_params, groups_discard_params, groups_list_params, groups_log_params,
    groups_members_update_params, groups_peer_invite_params, groups_peer_register_params,
    groups_peer_revoke_params, groups_rename_params, groups_retry_params, groups_send_params,
    groups_state_params, groups_stop_params, normalize_group_attachment_mime, offers_group_method,
    offers_group_safety_method, parse_group_attachment_download_response,
    parse_group_attachment_manifest, parse_group_attachment_upload_response,
    safe_group_attachment_download_name, sniff_group_attachment_mime,
    validate_group_attachment_bytes, validate_group_attachment_manifest,
    validate_group_attachment_manifests, validate_group_attachment_name,
    validate_group_list_next_offset, validate_group_room_profile,
};
pub use hermes_config::{
    HermesLaunchTarget, RegistryImport, RegistryImportedConnection, default_registry_path,
    load_hermes_launch_target, load_launch_target_from, load_registry_connections,
};
pub use host_terminal::{
    HOST_TERMINAL_PATH, HOST_TERMINAL_SOCKET, HostTerminalDial, HostTerminalError,
    HostTerminalOptions, host_terminal_dial, host_terminal_ws_url,
};
pub use host_terminal_session::{
    HostTerminalSession, HostTerminalSessionError, TerminalBytes, TerminalClose, TerminalEvent,
    TerminalMeta, TerminalState, classify_close, close_host_terminal,
};
pub use model::{
    AdmissionRef, AdmissionStatus, ApprovalJob, ApprovalRequest, AttachInfo, AttachedImageResult,
    CapabilitiesResult, CatalogEntry, ClarifyPrompt, ClarifyQuestion, ClientIdentity,
    CommandCatalogMeta, CommandCategory, CommandDispatchResult, CommandsCatalogResult,
    CompleteSlashResult, CompletionItem, CompletionItemsResult, ConfigFieldSchema,
    ConfigSchemaResponse, ConfigSetReceipt, ContextBreakdownResult, ContextCategory,
    ContextFileSource, DelegationOutcome, DetachedHold, FailedDelegation, FileAttachResult,
    GatewayEvent, McpServerEntry, ModelCapabilities, ModelMutationReceipt, ModelOptionsResult,
    ModelProvider, NON_CHAT_SESSION_SOURCES, OpenRequestEntry, PaginatedSessions, ProfileModelPin,
    ProfileRow, ProfilesConfigureApplied, ProfilesConfigureResult, ProfilesCreateResult,
    ProfilesDescribeResult, ProfilesGetAssetResult, ProfilesListResult, ProfilesSetAssetResult,
    ProjectChoice, ProjectsTreeResult, PromptHistoryAddResult, PromptHistoryListResult,
    PromptReceiptResult, PromptRecheckDetachedHoldResult, PromptSubmitResult, RollbackCheckpoint,
    RollbackDiffResult, RollbackListResult, RollbackRestoreResult, RollbackSessionDiffResult,
    SessionAccountUsage, SessionActivateResult, SessionActiveItem, SessionActiveListResult,
    SessionCompressResult, SessionControlDispatch, SessionControlGoal, SessionControlGoalContract,
    SessionControlGoalGate, SessionControlHeartbeat, SessionControlLoop, SessionControlReadResult,
    SessionControlResult, SessionControlSnapshot, SessionCorrectionResult, SessionCreateResult,
    SessionDetachResult, SessionEventsSinceResult, SessionExportResult, SessionHistoryResult,
    SessionInfoLite, SessionInfoResult, SessionListResult, SessionMessagesResult,
    SessionResumeResult, SessionRow, SessionSearchHit, SessionSearchResult, SessionStats,
    SessionUsageResult, SessionWorkspaceMoveResult, SkillEntry, SlashExecResult,
    StoredTranscriptResult, StoredTranscriptRow, SubagentInterruptResult, SubagentListResult,
    SubagentSnapshot, SubagentSteerResult, SubagentTailResult, ToolsetEntry, TranscriptMessage,
    UiMetaConflict, count_tree_sessions, flatten_project_sessions, project_choices,
    project_session_ids,
};
pub use oauth::{
    CloudAuthRegion, DEFAULT_DEVICE_CLIENT_ID, DEFAULT_LOGIN_TIMEOUT, DeviceCodeResponse,
    DevicePoll, LoopbackError, NATIVE_FLOW_ID, NOUS_PORTAL_BASE_URL, NativeAuthorizeLaunch,
    NativeAuthorizeParams, NativeLoginCallback, PendingNativeLogin, PkcePair,
    build_native_authorize_url, exchange_native_code, exchange_native_code_with_headers,
    generate_pkce_pair, generate_state, native_refresh_url, native_token_url, open_browser,
    parse_loopback_callback, parse_token_response, poll_device_token, refresh_native_tokens,
    refresh_native_tokens_with_headers, request_device_code, resolve_native_authorize_url,
    resolve_native_authorize_url_with_cancel, start_native_login, wait_for_device_token,
};
pub use operations::{
    OPERATION_LOGS_PAGE_SIZES, OperationAction, OperationField, OperationalModule,
    logs_list_params, logs_response_has_more, normalize_logs_limit, operation_action,
    operation_action_params, operation_actions, operational_module, operational_modules,
    request_operation, request_operation_with_timeout, validate_operation_method,
};
pub use plugin_requests::{PluginHandler, PluginRequestHandlers};
pub use prompt_suggestion::{
    EMPTY_PROMPT_SUGGESTION, PROMPT_SUGGESTION_FRAME_TYPES, PromptSuggestionComposerContext,
    PromptSuggestionKeyEvent, PromptSuggestionTrack, accepts_prompt_suggestion,
    dismiss_prompt_suggestion, offered_prompt_suggestion, track_prompt_suggestion,
    track_prompt_suggestion_event,
};
pub use registry::{
    ConnectionInfo, ConnectionRegistry, ConnectionRoute, ConnectionStatus, ConnectionStatusChange,
    RoutedNotice, SupervisionPolicy,
};
pub use requests::{
    approval_respond_params, approval_respond_params_with_include, approval_server_answer,
    archive_mutate_params, branch_mutate_params, branch_mutate_params_with_through,
    clarify_lock_params, clarify_respond_params, clarify_skip_params, command_dispatch_params,
    commands_catalog_params, complete_path_params, complete_slash_params, compress_mutate_params,
    create_session_params, create_session_params_with_model, create_session_params_with_selection,
    delete_mutate_params, events_since_params, fast_config_set_params, file_attach_data_url_params,
    fresh_id, image_attach_bytes_params, interrupt_params, model_mutate_confirm_params,
    model_mutate_params, model_options_params, profile_description_params,
    profile_mcp_servers_params, profile_skills_params, profile_toolsets_params,
    profiles_list_params, prompt_cancel_params, prompt_history_add_params,
    prompt_history_list_params, prompt_receipt_params, prompt_recheck_detached_hold_params,
    prompt_replace_queued_params, prompt_resolve_unknown_params, prompt_resume_queue_params,
    reasoning_mutate_params, reattach_session_params, rename_mutate_params, resume_session_params,
    rewind_mutate_params, rollback_diff_params, rollback_list_params, rollback_restore_params,
    rollback_session_diff_params, scoped_params, session_account_usage_params,
    session_activate_params, session_active_list_params, session_context_breakdown_params,
    session_control_args, session_control_params, session_control_read_params,
    session_delete_params, session_detach_params, session_export_params, session_info_params,
    session_list_params, session_search_params, session_stats_params, session_transcript_params,
    session_usage_params, session_workspace_move_params, show_reasoning_config_set_params,
    slash_exec_params, steer_params, subagent_interrupt_params, subagent_list_params,
    subagent_steer_params, subagent_tail_params, submit_prompt_params,
    submit_prompt_params_with_attachments,
};
pub use server_requests::{
    SUPPORTED_SERVER_REQUESTS, ServerRequestCard, ServerRequestOption, is_supported_server_request,
    negotiated_server_requests, server_request_answer, server_request_negotiated,
};
pub use session_archive::{
    RestoreSnapshot, archived_session_list_path, parse_restore_snapshot,
    restore_session_patch_body, restore_session_patch_path, restore_session_snapshot_path,
};
pub use session_pin::{session_pin_patch_body, session_pin_patch_path};
pub use timeline::{Entry, EntryNotice, EntryRole, EntryStatus, Timeline, ToolGroup};
pub use workspace_files::{
    MAX_WORKSPACE_ENTRIES, MAX_WORKSPACE_PREVIEW_BYTES, WorkspaceEntry, WorkspaceFilePreview,
    WorkspaceListing, fetch_workspace_file_preview, fetch_workspace_listing,
    join_workspace_full_path, list_local_workspace_dir, parse_workspace_file_preview,
    parse_workspace_listing, read_local_workspace_preview, resolve_local_workspace_path,
    validate_workspace_relative_path, workspace_language_for_path,
};
