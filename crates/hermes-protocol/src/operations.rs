//! Catalog and routing guard for operational desktop modules (cron, usage/billing, logs,
//! capabilities, messaging, webhooks, inbox and starmap).
//!
//! This is the protocol foundation for gradual module rollout: every operational RPC goes through
//! the existing authenticated [`GatewayClient`], and methods are constrained to their module's
//! namespace so UI callers cannot accidentally bypass capability/auth checks or mix modules.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::client::GatewayClient;
use crate::error::ProtocolError;

/// One operational module exposed by the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OperationalModule {
    #[default]
    Cron,
    UsageBilling,
    Logs,
    Capabilities,
    Messaging,
    Webhooks,
    Inbox,
    Starmap,
}

impl OperationalModule {
    pub const ALL: [Self; 8] = [
        Self::Cron,
        Self::UsageBilling,
        Self::Logs,
        Self::Capabilities,
        Self::Messaging,
        Self::Webhooks,
        Self::Inbox,
        Self::Starmap,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Cron => "cron",
            Self::UsageBilling => "usage_billing",
            Self::Logs => "logs",
            Self::Capabilities => "capabilities",
            Self::Messaging => "messaging",
            Self::Webhooks => "webhooks",
            Self::Inbox => "inbox",
            Self::Starmap => "starmap",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Cron => "Scheduled tasks",
            Self::UsageBilling => "Usage & billing",
            Self::Logs => "Logs & maintenance",
            Self::Capabilities => "Capabilities",
            Self::Messaging => "Messaging",
            Self::Webhooks => "Webhooks",
            Self::Inbox => "Inbox",
            Self::Starmap => "Starmap",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Cron => "Cron jobs and scheduled maintenance",
            Self::UsageBilling => "Token usage, costs, billing and subscriptions",
            Self::Logs => "Gateway logs and maintenance operations",
            Self::Capabilities => "Runtime capabilities and feature negotiation",
            Self::Messaging => "Connected messaging platforms and channels",
            Self::Webhooks => "Incoming and outgoing webhooks",
            Self::Inbox => "Delegated messages and async inbox items",
            Self::Starmap => "Session/tool/agent map view",
        }
    }

    /// Read/list method used by the generic module view first (gateways may refuse it on older builds).
    pub fn primary_method(self) -> &'static str {
        match self {
            Self::Cron => "cron.list",
            Self::UsageBilling => "usage.summary",
            Self::Logs => "logs.list",
            Self::Capabilities => "runtime.describe",
            Self::Messaging => "messaging.status",
            Self::Webhooks => "webhooks.list",
            Self::Inbox => "inbox.list",
            Self::Starmap => "starmap.get",
        }
    }

    /// RPC method prefixes owned by this module.
    pub fn method_prefixes(self) -> &'static [&'static str] {
        match self {
            Self::Cron => &["cron.", "schedule."],
            Self::UsageBilling => &["billing.", "usage.", "subscription."],
            Self::Logs => &["logs.", "maintenance.", "log."],
            Self::Capabilities => &["capabilities.", "runtime."],
            Self::Messaging => &["messaging.", "platform."],
            Self::Webhooks => &["webhooks.", "webhook."],
            Self::Inbox => &["inbox.", "delegation."],
            Self::Starmap => &["starmap.", "map."],
        }
    }

    pub fn allows_method(self, method: &str) -> bool {
        self.method_prefixes()
            .iter()
            .any(|prefix| method.starts_with(prefix))
    }
}

/// All modules in stable UI order.
pub fn operational_modules() -> &'static [OperationalModule] {
    &OperationalModule::ALL
}

/// Resolve a module id (e.g. `usage_billing`) to its descriptor.
pub fn operational_module(id: &str) -> Option<OperationalModule> {
    let id = id.trim();
    OperationalModule::ALL
        .into_iter()
        .find(|module| module.id().eq_ignore_ascii_case(id))
}

/// Route an operational RPC through the existing authenticated gateway client after verifying
/// that the method belongs to `module`.
pub fn validate_operation_method(
    module: OperationalModule,
    method: &str,
) -> Result<(), ProtocolError> {
    let method = method.trim();
    if module.allows_method(method) {
        return Ok(());
    }
    Err(ProtocolError::Config(format!(
        "method `{method}` does not belong to operational module `{}`",
        module.id()
    )))
}

/// Route an operational RPC through the existing authenticated gateway client after verifying
/// that the method belongs to `module`.
pub fn request_operation(
    client: &GatewayClient,
    module: OperationalModule,
    method: &str,
    params: Value,
) -> Result<Value, ProtocolError> {
    validate_operation_method(module, method)?;
    client.request(method.trim(), params)
}

/// Same as [`request_operation`] with an explicit timeout.
pub fn request_operation_with_timeout(
    client: &GatewayClient,
    module: OperationalModule,
    method: &str,
    params: Value,
    timeout: std::time::Duration,
) -> Result<Value, ProtocolError> {
    validate_operation_method(module, method)?;
    client.request_with_timeout(method.trim(), params, timeout)
}

/// One write action offered for an operational module. The catalog is static metadata so the UI
/// can build inputs/confirmations without hard-coding RPC names or payload shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OperationAction {
    CronAdd,
    CronEdit,
    CronPause,
    CronResume,
    CronRemove,
    WebhookRotate,
    InboxRetry,
}

/// One text field on an [`OperationAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationField {
    pub key: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub required: bool,
    pub multiline: bool,
}

const CRON_ADD_FIELDS: &[OperationField] = &[
    OperationField {
        key: "name",
        label: "Name",
        placeholder: "Morning brief",
        required: false,
        multiline: false,
    },
    OperationField {
        key: "schedule",
        label: "Schedule",
        placeholder: "0 9 * * 1-5",
        required: true,
        multiline: false,
    },
    OperationField {
        key: "prompt",
        label: "Prompt",
        placeholder: "Summarize today's inbox",
        required: true,
        multiline: true,
    },
    OperationField {
        key: "deliver",
        label: "Deliver to",
        placeholder: "local or telegram:chat",
        required: false,
        multiline: false,
    },
];

const CRON_EDIT_FIELDS: &[OperationField] = &[
    OperationField {
        key: "job_id",
        label: "Job id",
        placeholder: "job-123",
        required: true,
        multiline: false,
    },
    OperationField {
        key: "name",
        label: "New name",
        placeholder: "Optional",
        required: false,
        multiline: false,
    },
    OperationField {
        key: "schedule",
        label: "New schedule",
        placeholder: "Optional cron expression",
        required: false,
        multiline: false,
    },
    OperationField {
        key: "prompt",
        label: "New prompt",
        placeholder: "Optional",
        required: false,
        multiline: true,
    },
    OperationField {
        key: "deliver",
        label: "New delivery target",
        placeholder: "Optional",
        required: false,
        multiline: false,
    },
];

const CRON_JOB_ID_FIELDS: &[OperationField] = &[OperationField {
    key: "job_id",
    label: "Job id",
    placeholder: "job-123",
    required: true,
    multiline: false,
}];

const WEBHOOK_ROTATE_FIELDS: &[OperationField] = &[OperationField {
    key: "name",
    label: "Route name",
    placeholder: "github-push",
    required: true,
    multiline: false,
}];

const INBOX_RETRY_FIELDS: &[OperationField] = &[OperationField {
    key: "session_id",
    label: "Inbox session id",
    placeholder: "cron-session-123",
    required: true,
    multiline: false,
}];

const CRON_ACTIONS: &[OperationAction] = &[
    OperationAction::CronAdd,
    OperationAction::CronEdit,
    OperationAction::CronPause,
    OperationAction::CronResume,
    OperationAction::CronRemove,
];
const WEBHOOK_ACTIONS: &[OperationAction] = &[OperationAction::WebhookRotate];
const INBOX_ACTIONS: &[OperationAction] = &[OperationAction::InboxRetry];

impl OperationAction {
    pub fn id(self) -> &'static str {
        match self {
            Self::CronAdd => "cron.add",
            Self::CronEdit => "cron.edit",
            Self::CronPause => "cron.pause",
            Self::CronResume => "cron.resume",
            Self::CronRemove => "cron.remove",
            Self::WebhookRotate => "webhooks.rotate",
            Self::InboxRetry => "inbox.retry",
        }
    }

    pub fn module(self) -> OperationalModule {
        match self {
            Self::CronAdd
            | Self::CronEdit
            | Self::CronPause
            | Self::CronResume
            | Self::CronRemove => OperationalModule::Cron,
            Self::WebhookRotate => OperationalModule::Webhooks,
            Self::InboxRetry => OperationalModule::Inbox,
        }
    }

    pub fn method(self) -> &'static str {
        self.id()
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::CronAdd => "Add job",
            Self::CronEdit => "Edit job",
            Self::CronPause => "Pause job",
            Self::CronResume => "Resume job",
            Self::CronRemove => "Remove job",
            Self::WebhookRotate => "Rotate secret",
            Self::InboxRetry => "Retry deliver",
        }
    }

    /// Destructive actions require an explicit confirmation before the RPC is sent.
    pub fn destructive(self) -> bool {
        matches!(self, Self::CronRemove | Self::WebhookRotate)
    }

    pub fn warning(self) -> Option<&'static str> {
        match self {
            Self::CronRemove => Some(
                "Removing this scheduled job cannot be undone; its schedule and stored prompt are deleted.",
            ),
            Self::WebhookRotate => Some(
                "Rotating the webhook secret immediately invalidates the previous signing secret; update every sender.",
            ),
            _ => None,
        }
    }

    pub fn fields(self) -> &'static [OperationField] {
        match self {
            Self::CronAdd => CRON_ADD_FIELDS,
            Self::CronEdit => CRON_EDIT_FIELDS,
            Self::CronPause | Self::CronResume | Self::CronRemove => CRON_JOB_ID_FIELDS,
            Self::WebhookRotate => WEBHOOK_ROTATE_FIELDS,
            Self::InboxRetry => INBOX_RETRY_FIELDS,
        }
    }
}

/// Actions available for one operational module in stable UI order.
pub fn operation_actions(module: OperationalModule) -> &'static [OperationAction] {
    match module {
        OperationalModule::Cron => CRON_ACTIONS,
        OperationalModule::Webhooks => WEBHOOK_ACTIONS,
        OperationalModule::Inbox => INBOX_ACTIONS,
        _ => &[],
    }
}

/// Resolve one action id (`cron.remove`, ...) within its module.
pub fn operation_action(module: OperationalModule, id: &str) -> Option<OperationAction> {
    let id = id.trim();
    operation_actions(module)
        .iter()
        .copied()
        .find(|action| action.id().eq_ignore_ascii_case(id))
}

/// Build the validated JSON params for an action from text inputs. Required fields are trimmed
/// and must be non-empty; empty optional fields are omitted. Error messages name the field, never
/// echo its value (so prompts/ids cannot leak into logs or UI errors).
pub fn operation_action_params(
    action: OperationAction,
    values: &BTreeMap<String, String>,
) -> Result<Value, ProtocolError> {
    let text = |key: &str| {
        values
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let required = |key: &str| -> Result<String, ProtocolError> {
        text(key).ok_or_else(|| {
            let label = action
                .fields()
                .iter()
                .find(|field| field.key == key)
                .map(|field| field.label)
                .unwrap_or(key);
            ProtocolError::Config(format!("{} needs {}.", action.title(), label))
        })
    };
    match action {
        OperationAction::CronAdd => {
            let schedule = required("schedule")?;
            let prompt = required("prompt")?;
            let mut params = json!({"schedule": schedule, "prompt": prompt});
            if let Some(name) = text("name") {
                params["name"] = json!(name);
            }
            if let Some(deliver) = text("deliver") {
                params["deliver"] = json!(deliver);
            }
            Ok(params)
        }
        OperationAction::CronEdit => {
            let job_id = required("job_id")?;
            let mut params = serde_json::Map::new();
            params.insert("job_id".to_owned(), json!(job_id));
            for key in ["name", "schedule", "prompt", "deliver"] {
                if let Some(value) = text(key) {
                    params.insert(key.to_owned(), json!(value));
                }
            }
            if params.len() == 1 {
                return Err(ProtocolError::Config(
                    "Edit job needs at least one field to update.".to_owned(),
                ));
            }
            Ok(Value::Object(params))
        }
        OperationAction::CronPause | OperationAction::CronResume | OperationAction::CronRemove => {
            Ok(json!({"job_id": required("job_id")?}))
        }
        OperationAction::WebhookRotate => Ok(json!({"name": required("name")?})),
        OperationAction::InboxRetry => Ok(json!({"session_id": required("session_id")?})),
    }
}

/// Allowed page sizes for the Logs module.
pub const OPERATION_LOGS_PAGE_SIZES: [usize; 3] = [50, 100, 200];

/// Clamp a requested logs page size to the nearest supported value.
pub fn normalize_logs_limit(limit: usize) -> usize {
    if limit <= 50 {
        50
    } else if limit <= 100 {
        100
    } else {
        200
    }
}

/// Params for `logs.list` paging.
pub fn logs_list_params(limit: usize, offset: usize) -> Value {
    json!({"limit": normalize_logs_limit(limit), "offset": offset})
}

/// Whether a `logs.list` response plausibly has another page. Prefers an explicit `has_more` /
/// `next_offset`, then `total`, then a full page of entries (`entries`/`logs`/`items`).
pub fn logs_response_has_more(response: &Value, limit: usize, offset: usize) -> bool {
    if let Some(has_more) = response.get("has_more").and_then(Value::as_bool) {
        return has_more;
    }
    if let Some(next_offset) = response.get("next_offset").and_then(Value::as_u64) {
        return next_offset as usize > offset;
    }
    let limit = normalize_logs_limit(limit);
    if let Some(total) = response
        .get("total")
        .or_else(|| response.get("count"))
        .and_then(Value::as_u64)
    {
        return offset.saturating_add(limit) < total as usize;
    }
    for key in ["entries", "logs", "items"] {
        if let Some(items) = response.get(key).and_then(Value::as_array) {
            return items.len() >= limit;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_catalog_is_complete_and_has_unique_ids_and_prefixes() {
        let mut ids = std::collections::HashSet::new();
        for module in operational_modules() {
            assert!(ids.insert(module.id()), "duplicate {}", module.id());
            assert!(!module.title().is_empty());
            assert!(!module.description().is_empty());
            assert!(!module.method_prefixes().is_empty());
            assert!(
                module.allows_method(module.primary_method()),
                "primary method {} outside {} namespace",
                module.primary_method(),
                module.id()
            );
            assert_eq!(operational_module(module.id()), Some(*module));
        }
        assert_eq!(ids.len(), 8);
        assert!(operational_module("unknown").is_none());
    }

    #[test]
    fn method_namespace_guard_blocks_cross_module_and_unknown_methods() {
        assert!(OperationalModule::Cron.allows_method("cron.list"));
        assert!(OperationalModule::Cron.allows_method("schedule.pause"));
        assert!(!OperationalModule::Cron.allows_method("billing.status"));
        assert!(OperationalModule::UsageBilling.allows_method("usage.summary"));
        assert!(!OperationalModule::UsageBilling.allows_method("session.list"));
        assert!(OperationalModule::Capabilities.allows_method("runtime.describe"));
        assert!(OperationalModule::Inbox.allows_method("delegation.list"));
        assert!(OperationalModule::Starmap.allows_method("starmap.get"));
    }

    #[test]
    fn operation_actions_have_valid_unique_ids_and_guarded_methods() {
        use std::collections::HashSet;
        let mut ids = HashSet::new();
        for module in operational_modules() {
            for action in operation_actions(*module) {
                assert_eq!(action.module(), *module);
                assert!(ids.insert(action.id()), "duplicate action {}", action.id());
                assert!(module.allows_method(action.method()));
                assert!(!action.title().is_empty());
                assert!(!action.fields().is_empty());
                for field in action.fields() {
                    assert!(!field.key.is_empty() && !field.label.is_empty());
                }
                if action.destructive() {
                    assert!(
                        action.warning().is_some(),
                        "{} needs a warning",
                        action.id()
                    );
                }
                assert_eq!(operation_action(*module, action.id()), Some(*action));
            }
        }
        assert!(operation_action(OperationalModule::Cron, "webhooks.rotate").is_none());
        assert_eq!(operation_actions(OperationalModule::Capabilities), &[]);
    }

    #[test]
    fn operation_action_params_validate_required_fields_without_echoing_values() {
        use std::collections::BTreeMap;
        let mut values = BTreeMap::new();
        values.insert("job_id".to_owned(), "  job-7  ".to_owned());
        assert_eq!(
            operation_action_params(OperationAction::CronPause, &values).unwrap(),
            json!({"job_id": "job-7"})
        );
        values.insert("schedule".to_owned(), " 0 9 * * * ".to_owned());
        values.insert("prompt".to_owned(), "secret prompt value".to_owned());
        values.insert("deliver".to_owned(), " ".to_owned());
        assert_eq!(
            operation_action_params(OperationAction::CronAdd, &values).unwrap(),
            json!({"schedule": "0 9 * * *", "prompt": "secret prompt value"})
        );
        let mut edit_only_id = BTreeMap::new();
        edit_only_id.insert("job_id".to_owned(), "job-7".to_owned());
        let error = operation_action_params(OperationAction::CronEdit, &edit_only_id)
            .expect_err("edit needs a change");
        assert!(error.to_string().contains("at least one field"));
        let missing_prompt = BTreeMap::from([
            ("schedule".to_owned(), "0 9 * * *".to_owned()),
            ("prompt".to_owned(), "  ".to_owned()),
        ]);
        let error = operation_action_params(OperationAction::CronAdd, &missing_prompt)
            .expect_err("prompt is required");
        assert!(error.to_string().contains("Prompt"), "{error}");
        assert!(!error.to_string().contains("0 9"));
        let mut update = BTreeMap::new();
        update.insert("job_id".to_owned(), "job-7".to_owned());
        update.insert("prompt".to_owned(), "new prompt".to_owned());
        assert_eq!(
            operation_action_params(OperationAction::CronEdit, &update).unwrap(),
            json!({"job_id": "job-7", "prompt": "new prompt"})
        );
        assert_eq!(
            operation_action_params(
                OperationAction::WebhookRotate,
                &BTreeMap::from([("name".to_owned(), "github".to_owned())])
            )
            .unwrap(),
            json!({"name": "github"})
        );
        assert_eq!(
            operation_action_params(
                OperationAction::InboxRetry,
                &BTreeMap::from([("session_id".to_owned(), "sess-1".to_owned())])
            )
            .unwrap(),
            json!({"session_id": "sess-1"})
        );
    }

    #[test]
    fn logs_pagination_clamps_limits_and_detects_more_pages() {
        assert_eq!(normalize_logs_limit(1), 50);
        assert_eq!(normalize_logs_limit(75), 100);
        assert_eq!(normalize_logs_limit(500), 200);
        assert_eq!(
            logs_list_params(300, 100),
            json!({"limit": 200, "offset": 100})
        );
        assert!(logs_response_has_more(&json!({"has_more": true}), 50, 0));
        assert!(!logs_response_has_more(
            &json!({"has_more": false, "entries": [1,2,3]}),
            50,
            0
        ));
        assert!(logs_response_has_more(&json!({"next_offset": 100}), 50, 50));
        assert!(!logs_response_has_more(&json!({"next_offset": 50}), 50, 50));
        assert!(logs_response_has_more(&json!({"total": 120}), 50, 50));
        assert!(!logs_response_has_more(&json!({"total": 120}), 50, 100));
        assert!(!logs_response_has_more(&json!({"entries": [1, 2]}), 50, 0));
        let full = json!({"entries": (0..50).collect::<Vec<_>>()});
        assert!(logs_response_has_more(&full, 50, 0));
    }

    #[test]
    fn validation_rejects_wrong_module_before_any_rpc() {
        assert!(validate_operation_method(OperationalModule::Cron, "cron.list").is_ok());
        assert!(validate_operation_method(OperationalModule::Cron, "session.list").is_err());
        let error = validate_operation_method(OperationalModule::Cron, "billing.status")
            .expect_err("wrong module must be rejected");
        assert!(matches!(error, ProtocolError::Config(_)));
        assert!(error.to_string().contains("does not belong"));
    }
}
