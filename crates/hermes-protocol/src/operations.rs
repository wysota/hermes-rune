//! Catalog and routing guard for operational desktop modules (cron, usage/billing, logs,
//! capabilities, messaging, webhooks, inbox and starmap).
//!
//! This is the protocol foundation for gradual module rollout: every operational RPC goes through
//! the existing authenticated [`GatewayClient`], and methods are constrained to their module's
//! namespace so UI callers cannot accidentally bypass capability/auth checks or mix modules.

use serde_json::Value;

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
    fn validation_rejects_wrong_module_before_any_rpc() {
        assert!(validate_operation_method(OperationalModule::Cron, "cron.list").is_ok());
        assert!(validate_operation_method(OperationalModule::Cron, "session.list").is_err());
        let error = validate_operation_method(OperationalModule::Cron, "billing.status")
            .expect_err("wrong module must be rejected");
        assert!(matches!(error, ProtocolError::Config(_)));
        assert!(error.to_string().contains("does not belong"));
    }
}
