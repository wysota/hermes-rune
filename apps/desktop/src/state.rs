//! UI-thread state and the bridge to the background gateway client.
//!
//! Every blocking RPC runs on a `rune::task::spawn` worker and lands back through
//! `AppHandle::update`. State is only mutated on the UI thread.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hermes_protocol::requests::{
    approval_respond_params, clarify_skip_params, create_session_params_with_selection,
    fast_config_set_params, fresh_id, interrupt_params, model_mutate_params, model_options_params,
    reasoning_mutate_params, reattach_session_params, resume_session_params, submit_prompt_params,
};
use hermes_protocol::{
    ApprovalRequest, AuthProvider, ClientIdentity, ConfigSetReceipt, Connection, Endpoint,
    GatewayClient, GatewayEvent, ModelCapabilities, ModelMutationReceipt, ModelOptionsResult,
    ModelProvider, Notice, PromptSubmitResult, ProtocolError, SessionCreateResult,
    SessionHistoryResult, SessionInfoLite, SessionResumeResult, SessionRow, Timeline,
    flatten_project_sessions, import_hermes_session, list_remote_sessions, probe_remote_auth,
    resolve_target, sign_in_remote_with_provider,
};
use rune::{AppHandle, TextEdit};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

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

/// Per-model options remembered for this app run (restored when the model is picked again).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelPreset {
    pub effort: Option<String>,
    pub fast: Option<bool>,
}

/// The row whose model-options popup is open, and the key of its options button to anchor to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOptionsTarget {
    pub provider: String,
    pub provider_label: String,
    pub model: String,
    pub anchor_key: String,
}

/// UI-only fields for the remote password sign-in card. Password input uses a secure `TextEdit`
/// and the entered string is moved into one background sign-in call, never persisted or logged.
pub struct SignInState {
    pub url: String,
    pub display_host: String,
    pub providers: Vec<AuthProvider>,
    pub provider: String,
    pub username: TextEdit,
    pub password: TextEdit,
    pub submitting: bool,
    pub error: Option<String>,
}

impl SignInState {
    pub fn new(
        url: String,
        display_host: String,
        providers: Vec<AuthProvider>,
        provider: String,
    ) -> Self {
        Self {
            url,
            display_host,
            providers,
            provider,
            username: TextEdit::new(""),
            password: TextEdit::new("").secure(),
            submitting: false,
            error: None,
        }
    }

    pub fn provider_label(&self) -> &str {
        self.providers
            .iter()
            .find(|provider| provider.name == self.provider)
            .map(AuthProvider::label)
            .unwrap_or(&self.provider)
    }

    pub fn ready_to_submit(&self) -> bool {
        !self.submitting && !self.username.text.trim().is_empty() && !self.password.text.is_empty()
    }
}

pub struct State {
    pub endpoint: Endpoint,
    pub demo: bool,
    /// `Some(true)` forces the dark palette, `Some(false)` the light palette; `None` follows the OS.
    pub appearance: Option<bool>,
    pub phase: Phase,
    pub host: String,
    pub sessions: Vec<SessionRow>,
    pub sessions_total: i64,
    pub loading_more_sessions: bool,
    pub selected: Option<String>,
    /// Runtime id the gateway uses in events; differs from the durable session id.
    pub runtime_session: Option<String>,
    /// Canonical owner's execution generation; required to interrupt a turn or answer a prompt.
    pub execution_generation: Option<i64>,
    pub title: String,
    pub timeline: Timeline,
    pub draft: TextEdit,
    /// A send/resume/turn is in flight; session switching and another send wait for it.
    pub busy: bool,
    /// The prompt has been admitted and `session.interrupt` can stop it.
    pub can_stop: bool,
    pub loading_history: bool,
    pub pending_approval: Option<PendingApproval>,
    pub sign_in: Option<SignInState>,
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
    pub model_picker_open: bool,
    pub model_search: TextEdit,
    /// Most-recently used models, newest first (this run only).
    pub recent_models: Vec<ModelChoice>,
    /// Secondary model-options popup anchored beside the chooser row.
    pub model_options_target: Option<ModelOptionsTarget>,
    /// Per-model effort/fast presets remembered for this run.
    pub model_presets: HashMap<(String, String), ModelPreset>,
    /// Current context's reasoning effort (`none` = thinking off, empty = inherit).
    pub reasoning_effort: String,
    /// The level the gateway route actually sends when it clamps the pick (from session.info).
    pub reasoning_effort_wire: String,
    pub fast_mode: bool,
    pub service_tier: String,
    /// A model-option RPC is in flight; option controls wait for it.
    pub model_option_busy: bool,
    pub session_revision: Option<i64>,
    pub error: Option<String>,
    pub note: Option<String>,
    pub handle: Option<AppHandle<State>>,
    pub client: Option<GatewayClient>,
    pub connection: Option<Connection>,
    connect_gen: u64,
    sessions_seq: u64,
    history_seq: u64,
    send_seq: u64,
    auto_selected: bool,
    /// Set when an established connection drops with a selected session; the next successful
    /// connection reattaches it from a fresh snapshot instead of showing a stale transcript.
    pending_resume: bool,
    reconnect_attempt: u32,
    /// True while start_connect is running an attempt scheduled by the reconnect backoff.
    auto_reconnect: bool,
    models_seq: u64,
    active_model_seq: u64,
    model_switch_seq: u64,
    model_option_seq: u64,
}

impl State {
    pub fn new(endpoint: Endpoint, handle: Option<AppHandle<State>>) -> Self {
        Self {
            endpoint,
            demo: false,
            appearance: None,
            phase: Phase::Connecting,
            host: "Connecting…".to_owned(),
            sessions: Vec::new(),
            sessions_total: 0,
            loading_more_sessions: false,
            selected: None,
            runtime_session: None,
            execution_generation: None,
            title: "Hermes".to_owned(),
            timeline: Timeline::new(),
            draft: TextEdit::new(""),
            busy: false,
            can_stop: false,
            loading_history: false,
            pending_approval: None,
            sign_in: None,
            model_providers: Vec::new(),
            model_catalog_loading: false,
            default_model: None,
            active_model: None,
            preferred_model: None,
            pending_model: None,
            model_picker_open: false,
            model_search: TextEdit::new(""),
            recent_models: Vec::new(),
            model_options_target: None,
            model_presets: HashMap::new(),
            reasoning_effort: String::new(),
            reasoning_effort_wire: String::new(),
            fast_mode: false,
            service_tier: String::new(),
            model_option_busy: false,
            session_revision: None,
            error: None,
            note: None,
            handle,
            client: None,
            connection: None,
            connect_gen: 0,
            sessions_seq: 0,
            history_seq: 0,
            send_seq: 0,
            auto_selected: false,
            pending_resume: false,
            reconnect_attempt: 0,
            auto_reconnect: false,
            models_seq: 0,
            active_model_seq: 0,
            model_switch_seq: 0,
            model_option_seq: 0,
        }
    }

    fn reset_session_policy_state(&mut self) {
        self.reasoning_effort.clear();
        self.reasoning_effort_wire.clear();
        self.fast_mode = false;
        self.service_tier.clear();
        self.model_options_target = None;
        self.model_option_busy = false;
    }

    /// Start connecting once the first frame exists. No-op in demo/scene states.
    pub fn begin(&mut self) {
        if !self.demo && self.phase != Phase::Ready {
            self.start_connect();
        }
    }

    /// Monotonic epoch for the displayed transcript. It changes when the user switches session or
    /// starts a new chat, so the view remounts the scroll viewport at the bottom.
    pub fn transcript_epoch(&self) -> u64 {
        self.history_seq
    }

    /// True while waiting between automatic reconnect attempts for a previously selected session.
    pub fn is_waiting_to_reconnect(&self) -> bool {
        self.phase == Phase::Connecting && self.pending_resume && !self.demo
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
        self.connect_gen += 1;
        let generation = self.connect_gen;
        // Invalidate all in-flight work from the previous connection.
        self.sessions_seq += 1;
        self.history_seq += 1;
        self.send_seq += 1;
        if let Some(old) = self.connection.take() {
            old.client.close();
        }
        self.client = None;
        self.phase = Phase::Connecting;
        self.host = "Connecting…".to_owned();
        self.error = None;
        self.note = None;
        self.sign_in = None;
        self.busy = false;
        self.can_stop = false;
        self.loading_history = false;
        self.loading_more_sessions = false;
        self.pending_approval = None;
        self.runtime_session = None;
        self.execution_generation = None;
        self.session_revision = None;
        self.active_model = None;
        self.model_picker_open = false;
        self.model_search.clear();
        self.reset_session_policy_state();
        self.timeline.finalize_streaming();

        let endpoint = self.endpoint.clone();
        let probe_url = match &endpoint {
            // No static token and no signed-in session: check the remote's auth gate before
            // dialling. Open gateways fall straight through to the normal WebSocket connect.
            Endpoint::Remote { url, token: None } => Some(url.clone()),
            _ => None,
        };
        let fallback_remote = match &endpoint {
            Endpoint::RemoteSignIn { session } => Some(session.base_url().to_owned()),
            _ => None,
        };
        let may_reset_signin = matches!(&endpoint, Endpoint::RemoteSignIn { .. });
        let task = rune::task::spawn("hermes gateway connect", move || {
            let mut imported_session: Option<Arc<hermes_protocol::RemoteSession>> = None;
            let mut imported_target: Option<hermes_protocol::GatewayTarget> = None;
            if let Some(url) = probe_url {
                match probe_remote_auth(&url) {
                    Ok(info) if info.auth_required => {
                        // Reuse an existing Hermes Desktop sign-in for this host when its cookie
                        // database has a readable Hermes session. If those cookies are stale (for
                        // example after a gateway restart), fall through to the sign-in card.
                        if let Some(session) = import_hermes_session(&url) {
                            let session = Arc::new(session);
                            if let Ok(target) = session.gateway_target() {
                                imported_session = Some(session);
                                imported_target = Some(target);
                            }
                        }
                        if imported_target.is_none() {
                            if let Some(provider) = info.password_provider() {
                                let provider_name = provider.name.clone();
                                let providers = info.providers.clone();
                                let host = info.display_host.clone();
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
                                    s.sign_in =
                                        Some(SignInState::new(url, host, providers, provider_name));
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

            let connected = if let Some(target) = imported_target.take() {
                GatewayClient::connect(target, ClientIdentity::default())
            } else {
                match resolve_target(&endpoint) {
                    Ok(target) => GatewayClient::connect(target, ClientIdentity::default()),
                    Err(error) => Err(error),
                }
            };
            let mut connection = match connected {
                Ok(connection) => connection,
                Err(error) => {
                    let reset_signin = may_reset_signin && matches!(error, ProtocolError::Auth(_));
                    let message = friendly_error(&error);
                    handle.update(move |s, tx| {
                        if s.connect_gen != generation {
                            return;
                        }
                        if reset_signin {
                            if let Some(url) = fallback_remote {
                                s.endpoint = Endpoint::Remote { url, token: None };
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
                            s.timeline.finalize_streaming();
                        } else {
                            s.fail_connect_attempt(is_auto, message);
                        }
                        tx.instant();
                    });
                    return;
                }
            };
            let notices = connection.take_notices();
            let client = connection.client.clone();
            let host = connection.target.display_host.clone();
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                if let Some(session) = imported_session {
                    // Reconnects now use the imported cookie session (fresh tickets until the
                    // gateway invalidates it; there is no password to renew it with).
                    s.endpoint = Endpoint::RemoteSignIn { session };
                }
                s.connection = Some(connection);
                s.client = Some(client);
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
                s.loading_more_sessions = false;
                s.pending_approval = None;
                s.timeline.finalize_streaming();
                let should_resume = s.pending_resume && s.selected.is_some();
                s.pending_resume = false;
                s.fetch_model_defaults(false);
                s.refresh_sessions();
                if should_resume {
                    s.resume_active_session();
                }
                tx.instant();
            });

            let Some(notices) = notices else { return };
            let bridge = handle.clone();
            let _ = rune::task::serve("hermes gateway notices", notices, move |notice| {
                let bridge = bridge.clone();
                bridge.update(move |s, tx| {
                    if s.connect_gen != generation {
                        return;
                    }
                    s.handle_notice(notice);
                    tx.instant();
                });
                ControlFlow::Continue(())
            });
        });
        if let Err(error) = task {
            self.fail_connect_attempt(is_auto, format!("Could not start connection task: {error}"));
        }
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
        self.loading_more_sessions = false;
        self.pending_approval = None;
        self.timeline.finalize_streaming();
        if is_auto
            && self.reconnect_attempt < MAX_RECONNECT_ATTEMPTS
            && self.handle.is_some()
            && !self.demo
        {
            self.reconnect_attempt += 1;
            let attempt = self.reconnect_attempt;
            let delay_ms: u64 = match attempt {
                1 => 500,
                2 => 1_000,
                3 => 2_000,
                4 => 3_000,
                5 => 5_000,
                6 => 8_000,
                _ => 10_000,
            };
            let delay = Duration::from_millis(delay_ms);
            let wait = if delay_ms < 1_000 {
                format!("{delay_ms} ms")
            } else {
                format!("{} s", delay_ms / 1_000)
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
        self.model_options_target = None;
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
        self.model_options_target = None;
        self.model_search.clear();
    }

    /// Capabilities for one provider/model pair from the last `model.options` response.
    pub fn model_capabilities(&self, provider: &str, model: &str) -> Option<&ModelCapabilities> {
        self.model_providers
            .iter()
            .find(|row| row.slug == provider)
            .and_then(|row| row.capabilities_for(model))
    }

    pub fn model_is_displayed(&self, provider: &str, model: &str) -> bool {
        self.displayed_model().is_some_and(|choice| {
            choice.model == model && (choice.provider == provider || choice.provider.is_empty())
        })
    }

    pub fn preset_for(&self, provider: &str, model: &str) -> Option<&ModelPreset> {
        self.model_presets
            .get(&(provider.to_owned(), model.to_owned()))
    }

    /// Raw effort shown for a row: the live/draft value for the active model, else its remembered
    /// preset (empty = inherit the profile default).
    pub fn effort_for_model(&self, provider: &str, model: &str) -> String {
        if self.model_is_displayed(provider, model) {
            self.reasoning_effort.clone()
        } else {
            self.preset_for(provider, model)
                .and_then(|preset| preset.effort.clone())
                .unwrap_or_default()
        }
    }

    pub fn fast_for_model(&self, provider: &str, model: &str) -> bool {
        if self.model_is_displayed(provider, model) {
            self.fast_mode
        } else {
            self.preset_for(provider, model)
                .and_then(|preset| preset.fast)
                .unwrap_or(false)
        }
    }

    /// Open (or toggle closed) the secondary options popup anchored beside a model row.
    pub fn open_model_options(
        &mut self,
        provider: &str,
        provider_label: &str,
        model: &str,
        anchor_key: &str,
    ) {
        if self.busy || self.model_option_busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        let target = ModelOptionsTarget {
            provider: provider.to_owned(),
            provider_label: provider_label.to_owned(),
            model: model.to_owned(),
            anchor_key: anchor_key.to_owned(),
        };
        if self.model_options_target.as_ref() == Some(&target) {
            self.model_options_target = None;
        } else {
            self.model_options_target = Some(target);
        }
    }

    pub fn close_model_options(&mut self) {
        self.model_options_target = None;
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

    fn apply_local_preset(&mut self, preset: &ModelPreset) {
        self.apply_local_policy(preset.effort.as_deref(), preset.fast);
    }

    pub fn set_model_effort(&mut self, effort: &str) {
        let level = normalize_effort(effort);
        if !REASONING_EFFORTS.contains(&level.as_str()) {
            return;
        }
        self.apply_model_option_patch(Some(level), None);
    }

    pub fn toggle_model_thinking(&mut self) {
        let Some(target) = self.model_options_target.clone() else {
            return;
        };
        let current = resolved_effort(&self.effort_for_model(&target.provider, &target.model));
        let next = if current == "none" { "medium" } else { "none" };
        self.apply_model_option_patch(Some(next.to_owned()), None);
    }

    pub fn toggle_model_fast(&mut self) {
        let Some(target) = self.model_options_target.clone() else {
            return;
        };
        let next = !self.fast_for_model(&target.provider, &target.model);
        self.apply_model_option_patch(None, Some(next));
    }

    fn apply_model_option_patch(&mut self, effort: Option<String>, fast: Option<bool>) {
        if self.busy || self.model_option_busy || (self.phase != Phase::Ready && !self.demo) {
            return;
        }
        let Some(target) = self.model_options_target.clone() else {
            return;
        };
        let target_current = self.model_is_displayed(&target.provider, &target.model);
        let key = (target.provider.clone(), target.model.clone());

        if !target_current || self.demo || self.selected.is_none() && self.runtime_session.is_none()
        {
            let entry = self.model_presets.entry(key).or_default();
            if let Some(effort) = &effort {
                entry.effort = Some(effort.clone());
            }
            if let Some(fast) = fast {
                entry.fast = Some(fast);
            }
            if target_current {
                self.apply_local_policy(effort.as_deref(), fast);
            }
            return;
        }

        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.model_option_busy = true;
        self.model_option_seq += 1;
        let seq = self.model_option_seq;
        let generation = self.connect_gen;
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
                if s.connect_gen != generation || s.model_option_seq != seq {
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
                        let entry = s.model_presets.entry(key).or_default();
                        if let Some(effort) =
                            outcome.applied.effort.clone().or_else(|| effort.clone())
                        {
                            entry.effort = Some(effort);
                        }
                        if let Some(fast) = outcome.applied.fast.or(fast) {
                            entry.fast = Some(fast);
                        }
                        if outcome.applied.deferred {
                            s.note = Some(
                                "Model option recorded; it applies when the current turn ends."
                                    .to_owned(),
                            );
                        }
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
        if self.busy || (self.phase != Phase::Ready && !self.demo) {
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
        let preset = self
            .model_presets
            .get(&(choice.provider.clone(), choice.model.clone()))
            .cloned();
        self.model_picker_open = false;
        self.model_options_target = None;
        self.model_search.clear();
        self.error = None;
        // Any in-flight session-model refresh must not overwrite the pick we are applying now.
        self.active_model_seq += 1;

        if self.selected.is_none() && self.runtime_session.is_none() {
            self.pending_model = Some(choice.clone());
            self.preferred_model = Some(choice.clone());
            self.record_recent_model(&choice);
            if let Some(preset) = &preset {
                self.apply_local_preset(preset);
            }
            return;
        }
        if self.demo {
            self.active_model = Some(choice.clone());
            self.preferred_model = Some(choice.clone());
            self.record_recent_model(&choice);
            if let Some(preset) = &preset {
                self.apply_local_preset(preset);
            }
            if let Some(row) = self
                .selected
                .as_deref()
                .and_then(|id| self.sessions.iter_mut().find(|row| row.id == id))
            {
                row.model = choice.model;
            }
            return;
        }

        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.busy = true;
        self.can_stop = false;
        self.note = Some("Switching model…".to_owned());
        self.model_switch_seq += 1;
        let seq = self.model_switch_seq;
        let generation = self.connect_gen;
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
                preset.as_ref(),
            );
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.model_switch_seq != seq {
                    return;
                }
                s.busy = false;
                s.note = None;
                match outcome {
                    Ok(outcome) => {
                        s.runtime_session = Some(outcome.runtime_id);
                        if let Some(stored) = outcome.stored_session_id
                            && s.selected.is_none()
                        {
                            s.selected = Some(stored);
                        }
                        s.session_revision = Some(outcome.revision);
                        s.note_generation(Some(outcome.execution_generation));
                        if let Some(info) = outcome.info {
                            s.apply_session_info(&info);
                        }
                        if let Some(effort) = outcome.effort {
                            s.reasoning_effort = normalize_effort(&effort);
                            s.reasoning_effort_wire.clear();
                        }
                        if let Some(fast) = outcome.fast {
                            s.fast_mode = fast;
                            s.service_tier = outcome.service_tier.clone().unwrap_or_else(|| {
                                if fast { "priority" } else { "normal" }.to_owned()
                            });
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
                        if let Some(error) = outcome.option_error {
                            s.error = Some(format!(
                                "Model switched, but its options could not be applied: {error}"
                            ));
                        } else {
                            s.error = None;
                        }
                    }
                    Err(error) => {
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
        let username = sign_in.username.text.trim().to_owned();
        let password = sign_in.password.text.clone();
        if let Some(sign_in) = self.sign_in.as_mut() {
            sign_in.submitting = true;
            sign_in.error = None;
        }
        self.error = None;
        self.note = Some("Signing in…".to_owned());
        let generation = self.connect_gen;
        let _ = rune::task::spawn("hermes remote sign in", move || {
            let outcome = sign_in_remote_with_provider(&url, &provider, &username, &password)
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
                        s.endpoint = Endpoint::RemoteSignIn { session };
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

    fn request_sessions(&mut self, limit: usize, offset: usize, append: bool) {
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        let endpoint = self.endpoint.clone();
        self.sessions_seq += 1;
        let seq = self.sessions_seq;
        let generation = self.connect_gen;
        if append {
            self.loading_more_sessions = true;
        }
        let _ = rune::task::spawn("hermes session list", move || {
            // Signed-in and token remotes use the authoritative REST list (all rows, paging).
            // Local attach falls back to the WebSocket project tree preview.
            let rest = match &endpoint {
                Endpoint::LocalAttach { .. } => None,
                Endpoint::Remote { url, token } => {
                    Some(list_remote_sessions(url, token.as_deref(), limit, offset))
                }
                Endpoint::RemoteSignIn { session } => Some(session.list_sessions(limit, offset)),
            };
            let result: Result<(Vec<SessionRow>, Option<i64>), ProtocolError> = match rest {
                Some(Ok(page)) => Ok((page.sessions, Some(page.total))),
                Some(Err(error)) => {
                    if append {
                        Err(error)
                    } else {
                        match fetch_tree_sessions(&client) {
                            Ok(rows) => Ok((rows, None)),
                            // The REST error is the more useful one when the WebSocket fallback
                            // also fails (e.g. a remote without the older tree shape).
                            Err(_) => Err(error),
                        }
                    }
                }
                None => fetch_tree_sessions(&client).map(|rows| (rows, None)),
            };
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.sessions_seq != seq {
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
                                        .find(|row| row.source != "cron" && !row.archived)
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
        self.runtime_session = None;
        self.execution_generation = None;
        self.pending_approval = None;
        self.busy = false;
        self.can_stop = false;
        self.error = None;
        self.note = Some("Reattaching session…".to_owned());
        self.history_seq += 1;
        let seq = self.history_seq;
        let generation = self.connect_gen;
        let requested = stored.clone();
        let _ = rune::task::spawn("hermes session reattach", move || {
            let result = client
                .request("session.resume", reattach_session_params(&requested))
                .and_then(|value| parse_value::<SessionResumeResult>(value, "session.resume"));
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
                    }
                }
                tx.instant();
            });
        });
    }

    fn apply_resumed_session(&mut self, snapshot: SessionResumeResult, requested: &str) {
        let SessionResumeResult {
            session_id,
            stored_session_id,
            messages,
            running,
            execution_generation,
            prompts,
            revision,
            info,
            ..
        } = snapshot;
        self.runtime_session = Some(session_id.clone());
        self.selected = Some(
            stored_session_id
                .filter(|stored| !stored.is_empty())
                .unwrap_or_else(|| requested.to_owned()),
        );
        self.pending_model = None;
        self.model_options_target = None;
        self.session_revision = revision;
        self.note_generation(execution_generation);
        if let Some(info) = info {
            self.apply_session_info(&info);
        }
        self.timeline.load_history(&messages);
        self.loading_history = false;
        self.error = None;
        self.note = None;
        let running = running.unwrap_or(false);
        self.busy = running;
        self.can_stop = running && self.execution_generation.is_some();
        self.pending_approval = None;
        // Outstanding prompts arrive inside the snapshot on canonical owners; feed them through
        // the same handler as live events so an approval card is restored (or a clarify skipped).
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
            self.handle_event(event);
        }
    }

    /// Open a stored session's durable transcript. Does not build a live agent; that happens on
    /// the first send through `session.resume`.
    pub fn select_session(&mut self, id: &str) {
        if self.busy || matches!(self.phase, Phase::SignInRequired | Phase::Connecting) {
            return;
        }
        self.pending_resume = false;
        self.reconnect_attempt = 0;
        self.auto_reconnect = false;
        self.loading_more_sessions = false;
        self.pending_model = None;
        self.active_model = None;
        self.session_revision = None;
        self.model_picker_open = false;
        self.model_search.clear();
        self.reset_session_policy_state();
        let row = self.sessions.iter().find(|row| row.id == id).cloned();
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
        self.title = row.display_title().to_owned();
        self.timeline = Timeline::new();
        self.pending_approval = None;
        self.error = None;
        self.note = None;
        self.loading_history = true;
        self.history_seq += 1;
        let seq = self.history_seq;
        let generation = self.connect_gen;
        let requested = id.to_owned();
        let _ = rune::task::spawn("hermes session.history", move || {
            let result = client
                .request("session.history", json!({"session_id": requested}))
                .and_then(|value| parse_value::<SessionHistoryResult>(value, "session.history"));
            handle.update(move |s, tx| {
                if s.connect_gen != generation
                    || s.history_seq != seq
                    || s.selected.as_deref() != Some(requested.as_str())
                {
                    return;
                }
                s.loading_history = false;
                match result {
                    Ok(history) => {
                        s.timeline.load_history(&history.messages);
                        s.error = None;
                    }
                    Err(error) => {
                        s.timeline = Timeline::new();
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
        if self.busy || matches!(self.phase, Phase::SignInRequired | Phase::Connecting) {
            return;
        }
        self.pending_resume = false;
        self.reconnect_attempt = 0;
        self.auto_reconnect = false;
        self.loading_more_sessions = false;
        self.selected = None;
        self.runtime_session = None;
        self.execution_generation = None;
        self.session_revision = None;
        self.active_model = None;
        self.pending_model = None;
        self.model_picker_open = false;
        self.model_options_target = None;
        self.model_search.clear();
        self.title = "New chat".to_owned();
        self.timeline = Timeline::new();
        self.draft.clear();
        self.pending_approval = None;
        self.error = None;
        self.note = None;
        self.loading_history = false;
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

    pub fn can_send(&self) -> bool {
        !self.busy
            && !self.draft.text.trim().is_empty()
            && (self.demo || (self.phase == Phase::Ready && self.client.is_some()))
    }

    pub fn send(&mut self) {
        if !self.can_send() {
            return;
        }
        let prompt = self.draft.text.trim().to_owned();
        self.draft.clear();
        self.error = None;

        if self.demo {
            self.demo_send(&prompt);
            return;
        }
        let (Some(client), Some(handle)) = (self.client.clone(), self.handle.clone()) else {
            return;
        };
        self.send_seq += 1;
        let seq = self.send_seq;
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
        let user_entry = self.timeline.add_user_message(&prompt, Some(unix_now()));
        self.busy = true;
        self.can_stop = false;
        self.pending_approval = None;
        self.note = Some("Starting Hermes…".to_owned());

        let turn = TurnRequest {
            generation,
            seq,
            selected,
            runtime,
            new_chat_model,
            new_chat_reasoning,
            new_chat_service_tier,
        };
        let _ = rune::task::spawn("hermes prompt.submit", move || {
            let outcome = submit_turn(&client, &handle, &turn, &prompt);
            let prompt_for_ui = prompt.clone();
            handle.update(move |s, tx| {
                if s.connect_gen != generation || s.send_seq != seq {
                    return;
                }
                match outcome {
                    Ok(receipt_generation) => {
                        s.note_generation(receipt_generation);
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
                        s.note = None;
                        s.timeline.finalize_streaming();
                        s.timeline.mark_entry_failed(&user_entry);
                        if s.draft.text.is_empty() {
                            s.draft = TextEdit::new(prompt_for_ui);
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
        self.note = Some("Stopping…".to_owned());
        let generation = self.connect_gen;
        let params = interrupt_params(&runtime, self.execution_generation);
        let _ = rune::task::spawn("hermes session.interrupt", move || {
            let result = client.request("session.interrupt", params);
            handle.update(move |s, tx| {
                if s.connect_gen != generation {
                    return;
                }
                match result {
                    Ok(_) => {
                        s.busy = false;
                        s.can_stop = false;
                        s.note = Some("Stopped.".to_owned());
                        s.pending_approval = None;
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

    pub fn respond_approval(&mut self, choice: &str) {
        let Some(pending) = self.pending_approval.take() else {
            return;
        };
        if self.demo || matches!(pending.reply, ApprovalReply::Demo) {
            self.note = Some(format!("Demo: answered `{choice}` (nothing was sent)."));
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
                let _ = rune::task::spawn("hermes approval response", move || {
                    let result = client.respond(server_id, json!({"choice": choice}));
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
            }
            ApprovalReply::Canonical {
                prompt_id,
                execution_generation,
            } => {
                let Some(runtime) = self.runtime_session.clone() else {
                    self.pending_approval = Some(pending);
                    return;
                };
                let params =
                    approval_respond_params(&runtime, execution_generation, &prompt_id, &choice);
                let _ = rune::task::spawn("hermes approval.respond", move || {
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
            }
            ApprovalReply::Demo => unreachable!("handled above"),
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
                                self.pending_approval = Some(PendingApproval {
                                    reply: ApprovalReply::ServerRequest(id),
                                    request,
                                });
                                self.note = None;
                            }
                        }
                        Err(error) => {
                            self.decline_server_request(id, "approval request was malformed");
                            self.note =
                                Some(format!("Declined a malformed approval request ({error})."));
                        }
                    }
                }
            }
            Notice::UnsupportedServerRequest { method } => {
                self.note = Some(format!(
                    "Gateway asked for unsupported request `{method}`; the spike declined it."
                ));
            }
            Notice::Closed { reason } => {
                // Keep the section visible; reconnecting reattaches it from a fresh snapshot.
                self.model_picker_open = false;
                self.model_options_target = None;
                self.model_option_busy = false;
                self.model_search.clear();
                if self.selected.is_some() {
                    self.pending_resume = true;
                }
                self.pending_approval = None;
                self.timeline.finalize_streaming();
                let message = format!("Connection lost: {}", clip(&reason, 160));
                self.fail_connect_attempt(true, message);
            }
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

    fn handle_event(&mut self, event: GatewayEvent) {
        let payload_generation = event
            .payload
            .get("execution_generation")
            .and_then(Value::as_i64);
        let event_generation = event.execution_generation.or(payload_generation);

        match event.kind.as_str() {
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
                self.skip_canonical_clarify(&event, event_generation);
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
                    let info = SessionInfoLite {
                        model: text("model"),
                        provider: text("provider"),
                        reasoning_effort: text("reasoning_effort").or_else(|| text("effort")),
                        reasoning_effort_wire: text("reasoning_effort_wire"),
                        fast: event.payload.get("fast").and_then(Value::as_bool),
                        service_tier: text("service_tier"),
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
                    if let Some(selected) = self.selected.as_deref()
                        && let Some(row) = self.sessions.iter_mut().find(|row| row.id == selected)
                    {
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
                self.note = Some(
                    "The gateway could not replay every missed event; reopen the session to refresh."
                        .to_owned(),
                );
            }
            "message.start" | "message.delta" | "message.complete" | "tool.start"
            | "tool.progress" | "tool.complete" | "error" => {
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
                let completes = event.kind == "message.complete";
                self.timeline.apply_event(&event);
                if completes {
                    self.busy = false;
                    self.can_stop = false;
                    self.note = None;
                    self.pending_approval = None;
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
                self.pending_approval = Some(PendingApproval {
                    reply: ApprovalReply::Canonical {
                        prompt_id,
                        execution_generation: generation,
                    },
                    request,
                });
                self.note = None;
            }
            Err(error) => {
                self.send_canonical_approval(&runtime, generation, &prompt_id, "deny");
                self.note = Some(format!("Declined a malformed approval prompt ({error})."));
            }
        }
    }

    fn skip_canonical_clarify(&mut self, event: &GatewayEvent, event_generation: Option<i64>) {
        let Some(runtime) = self.runtime_session.clone() else {
            return;
        };
        if event.session_id.as_deref() != Some(runtime.as_str()) {
            return;
        }
        let prompt_id = event
            .payload
            .get("prompt_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let generation = event
            .payload
            .get("execution_generation")
            .and_then(Value::as_i64)
            .or(event_generation);
        let (Some(prompt_id), Some(generation), Some(client)) =
            (prompt_id, generation, self.client.clone())
        else {
            return;
        };
        let params = clarify_skip_params(&runtime, generation, &prompt_id);
        let _ = rune::task::spawn("hermes clarify.respond", move || {
            let _ = client.request("clarify.respond", params);
        });
        self.note = Some(
            "Skipped a clarify question: the Phase 0 spike has no clarify UI. The agent was told the answer is empty."
                .to_owned(),
        );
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
        match name {
            "empty" => {
                state.title = "New chat".to_owned();
            }
            "approval" => {
                state.selected = Some("demo-rust".to_owned());
                state.title = "Porting the Hermes UI to Rune".to_owned();
                state.timeline = demo_timeline();
                state.busy = true;
                state.can_stop = true;
                state.pending_approval = Some(PendingApproval {
                    reply: ApprovalReply::Demo,
                    request: demo_approval(),
                });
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
                    }],
                    "basic".to_owned(),
                ));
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
        if name == "models" || name == "model-options" {
            state.model_picker_open = true;
        }
        if name == "model-options" {
            state.model_options_target = Some(ModelOptionsTarget {
                provider: default_model.provider.clone(),
                provider_label: default_model.provider_label.clone(),
                model: default_model.model.clone(),
                anchor_key: "model-row-options-0-0".to_owned(),
            });
        }
        state
    }

    fn demo_send(&mut self, prompt: &str) {
        self.timeline.add_user_message(prompt, Some(unix_now()));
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
    effort: Option<String>,
    fast: Option<bool>,
    service_tier: Option<String>,
    option_error: Option<String>,
}

fn switch_model_blocking(
    client: &GatewayClient,
    selected: Option<String>,
    runtime: Option<String>,
    revision: Option<i64>,
    execution_generation: Option<i64>,
    choice: &ModelChoice,
    preset: Option<&ModelPreset>,
) -> Result<ModelSwitchOutcome, ProtocolError> {
    let fence =
        ensure_live_session_blocking(client, selected, runtime, revision, execution_generation)?;
    let value = client.request(
        "session.mutate",
        model_mutate_params(
            &fence.runtime_id,
            fence.revision,
            fence.execution_generation,
            &choice.provider,
            &choice.model,
            &fresh_id("model"),
        ),
    )?;
    let receipt: ModelMutationReceipt = parse_value(value, "session.mutate")?;
    if receipt.confirm_required || receipt.status.as_deref() == Some("confirmation_required") {
        return Err(ProtocolError::Rejected(
            receipt.confirm_message.unwrap_or_else(|| {
                "The gateway requires confirmation before switching to this model.".to_owned()
            }),
        ));
    }
    let mut revision = receipt.revision.unwrap_or(fence.revision);
    let mut execution_generation = receipt
        .execution_generation
        .unwrap_or(fence.execution_generation);
    let mut deferred = receipt.status.as_deref() == Some("deferred");
    let mut effort = None;
    let mut fast = None;
    let mut service_tier = None;
    let mut option_error = None;

    if let Some(preset) = preset.filter(|preset| preset.effort.is_some() || preset.fast.is_some()) {
        match apply_options_blocking(
            client,
            &fence.runtime_id,
            revision,
            execution_generation,
            preset.effort.as_deref(),
            preset.fast,
        ) {
            Ok(applied) => {
                revision = applied.revision;
                execution_generation = applied.generation;
                deferred |= applied.deferred;
                effort = applied.effort;
                fast = applied.fast;
                service_tier = applied.service_tier;
            }
            Err(error) => option_error = Some(friendly_error(&error)),
        }
    }

    Ok(ModelSwitchOutcome {
        runtime_id: fence.runtime_id,
        stored_session_id: fence.stored_session_id,
        revision,
        execution_generation,
        deferred,
        info: fence.info,
        effort,
        fast,
        service_tier,
        option_error,
    })
}

fn fetch_tree_sessions(client: &GatewayClient) -> Result<Vec<SessionRow>, ProtocolError> {
    let value = client.request("projects.tree", json!({}))?;
    let tree: hermes_protocol::ProjectsTreeResult = parse_value(value, "projects.tree")?;
    let mut rows = flatten_project_sessions(&tree, 80);
    // Match the REST recents filter, which excludes scheduled cron runs and archived rows.
    rows.retain(|row| row.source != "cron" && !row.archived);
    Ok(rows)
}

fn parse_value<T: DeserializeOwned>(value: Value, what: &str) -> Result<T, ProtocolError> {
    serde_json::from_value(value)
        .map_err(|error| ProtocolError::InvalidFrame(format!("{what} result: {error}")))
}

struct TurnRequest {
    generation: u64,
    seq: u64,
    selected: Option<String>,
    runtime: Option<String>,
    new_chat_model: Option<ModelChoice>,
    new_chat_reasoning: Option<String>,
    new_chat_service_tier: Option<String>,
}

/// Ensure a live runtime session exists and submit the prompt. Publishes the runtime id to state
/// before submitting so events emitted immediately after admission can be routed.
fn submit_turn(
    client: &GatewayClient,
    handle: &AppHandle<State>,
    turn: &TurnRequest,
    prompt: &str,
) -> Result<Option<i64>, ProtocolError> {
    let TurnRequest {
        generation,
        seq,
        selected,
        runtime,
        new_chat_model,
        new_chat_reasoning,
        new_chat_service_tier,
    } = turn;
    let (generation, seq) = (*generation, *seq);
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
    let runtime_for_ui = runtime_id.clone();
    let stored_for_ui = stored_id.clone();
    let handle_for_publish = handle.clone();
    let prompt_for_ui = prompt.to_owned();
    handle_for_publish.update(move |s, tx| {
        if s.connect_gen != generation || s.send_seq != seq {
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
        if s.title == "Hermes" || s.title == "New chat" {
            s.title = preview_title(&prompt_for_ui);
        }
        tx.instant();
    });

    let result = client.request(
        "prompt.submit",
        submit_prompt_params(&runtime_id, prompt, &fresh_id("sub")),
    )?;
    // The canonical receipt carries the admission's execution generation; older gateways omit it.
    let receipt: PromptSubmitResult = parse_value(result, "prompt.submit")?;
    Ok(receipt.execution_generation.or(session_generation))
}

pub fn friendly_error(error: &ProtocolError) -> String {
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
            capabilities: demo_capabilities(&[
                ("deepseek-v4-flash", true, true),
                ("qwen3-coder", false, false),
            ]),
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
            source: "desktop".to_owned(),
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
        "risk": "Deletes files under target/debug only."
    }))
    .unwrap_or_default()
}

fn demo_timeline() -> Timeline {
    let mut timeline = Timeline::new();
    timeline.add_user_message(
        "Can you sketch how the Rune client should stream a reply and still show approvals?",
        Some(unix_now() - 600.0),
    );
    timeline.apply_event(&GatewayEvent::new(
        "tool.start",
        Some("demo-runtime"),
        json!({
            "tool_id": "demo-tool-1",
            "name": "read_file",
            "context": "Read gateway-contract.openrpc.json",
            "preview": "session.resume → prompt.submit → message.delta"
        }),
    ));
    timeline.apply_event(&GatewayEvent::new(
        "tool.complete",
        Some("demo-runtime"),
        json!({
            "tool_id": "demo-tool-1",
            "name": "read_file",
            "summary": "Found message.delta, tool.start/complete and the approval server request."
        }),
    ));
    timeline.apply_event(&GatewayEvent::new(
        "message.start",
        Some("demo-runtime"),
        json!({}),
    ));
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
    timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        Some("demo-runtime"),
        json!({"text": reply}),
    ));
    timeline
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn model_options_update_draft_policy_and_remember_per_model_presets() {
        let mut state = State::demo_scene("empty");
        state.model_picker_open = true;
        state.model_options_target = Some(ModelOptionsTarget {
            provider: "anthropic".to_owned(),
            provider_label: "Anthropic".to_owned(),
            model: "claude-sonnet-4.5".to_owned(),
            anchor_key: "model-row-options-0-0".to_owned(),
        });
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
        assert_eq!(
            state
                .preset_for("anthropic", "claude-sonnet-4.5")
                .and_then(|preset| preset.effort.as_deref()),
            Some("medium")
        );
        assert_eq!(
            state
                .preset_for("anthropic", "claude-sonnet-4.5")
                .and_then(|preset| preset.fast),
            Some(true)
        );

        // Choosing another model with no preset keeps the current draft; setting its preset and
        // switching to it restores the saved effort/fast.
        state.choose_model("opencode-go".to_owned(), "deepseek-v4-flash".to_owned());
        assert_eq!(
            state.pending_model.as_ref().map(|c| c.model.as_str()),
            Some("deepseek-v4-flash")
        );
        state.open_model_options(
            "opencode-go",
            "OpenCode Go",
            "deepseek-v4-flash",
            "model-row-options-1-0",
        );
        state.set_model_effort("high");
        state.toggle_model_fast();
        assert_eq!(state.reasoning_effort, "high");
        state.choose_model("anthropic".to_owned(), "claude-opus-4.1".to_owned());
        state.choose_model("opencode-go".to_owned(), "deepseek-v4-flash".to_owned());
        assert_eq!(state.reasoning_effort, "high");
        assert!(!state.fast_mode);
    }

    #[test]
    fn options_for_an_inactive_model_only_save_a_preset() {
        let mut state = State::demo_scene("demo");
        state.open_model_options(
            "anthropic",
            "Anthropic",
            "claude-opus-4.1",
            "model-row-options-0-1",
        );
        state.set_model_effort("high");
        assert_eq!(state.reasoning_effort, "medium");
        assert_eq!(
            state
                .preset_for("anthropic", "claude-opus-4.1")
                .and_then(|preset| preset.effort.as_deref()),
            Some("high")
        );
        // Selecting the model restores that preset on the conversation.
        state.choose_model("anthropic".to_owned(), "claude-opus-4.1".to_owned());
        assert_eq!(state.reasoning_effort, "high");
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
        });
        assert_eq!(state.reasoning_effort, "high");
        assert_eq!(state.reasoning_effort_wire, "high");
        assert!(state.fast_mode);
        assert_eq!(state.service_tier, "priority");
    }

    #[test]
    fn model_options_cannot_open_while_a_turn_is_busy() {
        let mut state = State::demo_scene("streaming");
        state.open_model_options("anthropic", "Anthropic", "claude-sonnet-4.5", "row");
        assert!(state.model_options_target.is_none());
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
    fn connection_loss_keeps_the_selected_session_for_reattach() {
        let mut state = live_state("rt-1", 2);
        state.phase = Phase::Ready;
        state.selected = Some("stored-1".to_owned());
        state.handle = None; // no scheduler in a unit test -> terminal disconnect path
        state.handle_notice(Notice::Closed {
            reason: "gateway closed the socket".to_owned(),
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
}
