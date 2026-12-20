//! Curated per-agent configuration fields rendered from the gateway config schema.
//!
//! Field presence, labels and the section a key belongs to mirror Hermes Desktop's agent
//! settings pages; types, select options and descriptions are overridden by
//! `GET /api/config/schema` when the gateway supplies them.

use hermes_protocol::{ConfigFieldSchema, ConfigSchemaResponse};
use serde_json::{Map, Value, json};

use crate::state::AgentSection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Bool,
    Number,
    Select,
    String,
    Text,
    List,
}

impl FieldKind {
    pub fn schema_name(self) -> &'static str {
        match self {
            Self::Bool => "boolean",
            Self::Number => "number",
            Self::Select => "select",
            Self::String => "string",
            Self::Text => "text",
            Self::List => "list",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FieldSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: FieldKind,
    pub options: &'static [&'static str],
}

const fn field(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    kind: FieldKind,
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        description,
        kind,
        options: &[],
    }
}

const fn select(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    options: &'static [&'static str],
) -> FieldSpec {
    FieldSpec {
        key,
        label,
        description,
        kind: FieldKind::Select,
        options,
    }
}

const PERSONALITIES: &[&str] = &["", "default", "concise", "detailed", "playful"];
const IMAGE_INPUT_MODES: &[&str] = &["auto", "native", "text", "off"];
const MEMORY_PROVIDERS: &[&str] = &["", "builtin", "honcho", "mem0"];
const CONTEXT_ENGINES: &[&str] = &["default", "custom"];
const CODE_EXEC_MODES: &[&str] = &["project", "strict", "off"];
const SERVICE_TIERS: &[&str] = &["", "normal", "fast", "auto", "cold"];
const TOOL_ENFORCEMENT: &[&str] = &["auto", "strict", "off"];
const TERMINAL_BACKENDS: &[&str] = &[
    "local",
    "docker",
    "ssh",
    "modal",
    "daytona",
    "vercel_sandbox",
];
const APPROVAL_MODES: &[&str] = &["manual", "smart", "off"];

pub const CHAT_FIELDS: &[FieldSpec] = &[
    select(
        "display.personality",
        "Personality",
        "Default style for new chats. Leave empty to follow the built-in default.",
        PERSONALITIES,
    ),
    select(
        "timezone",
        "Timezone",
        "IANA timezone used for dates and scheduled work. Blank follows the system timezone.",
        &["", "UTC", "Europe/Warsaw", "America/New_York", "Asia/Tokyo"],
    ),
    field(
        "display.show_reasoning",
        "Show reasoning",
        "Show the model's thinking when the provider shares it.",
        FieldKind::Bool,
    ),
    select(
        "agent.image_input_mode",
        "Image input",
        "How images attached to a chat are handed to the model.",
        IMAGE_INPUT_MODES,
    ),
];

pub const MEMORY_FIELDS: &[FieldSpec] = &[
    field(
        "memory.memory_enabled",
        "Persistent memory",
        "Save durable memories that help future chats with this agent.",
        FieldKind::Bool,
    ),
    field(
        "memory.user_profile_enabled",
        "User profile",
        "Keep a compact profile of the user's preferences for future chats.",
        FieldKind::Bool,
    ),
    field(
        "memory.memory_char_limit",
        "Memory character budget",
        "Maximum size of the persistent memory store.",
        FieldKind::Number,
    ),
    field(
        "memory.user_char_limit",
        "User profile budget",
        "Maximum size of the stored user profile.",
        FieldKind::Number,
    ),
    select(
        "memory.provider",
        "Memory provider",
        "Plugin that stores memories. Empty uses the built-in store.",
        MEMORY_PROVIDERS,
    ),
    select(
        "context.engine",
        "Context engine",
        "Strategy used to assemble long-chat context.",
        CONTEXT_ENGINES,
    ),
    field(
        "compression.enabled",
        "Auto-compression",
        "Summarize older context when a chat grows too long.",
        FieldKind::Bool,
    ),
    field(
        "compression.threshold",
        "Compression threshold",
        "Fraction of the context window that triggers automatic compression.",
        FieldKind::Number,
    ),
    field(
        "compression.target_ratio",
        "Compression target ratio",
        "Target size of the summarized context relative to the threshold.",
        FieldKind::Number,
    ),
    field(
        "compression.protect_last_n",
        "Protect recent messages",
        "Number of newest messages never folded into the compression summary.",
        FieldKind::Number,
    ),
];

pub const WORKSPACE_FIELDS: &[FieldSpec] = &[
    field(
        "terminal.cwd",
        "Working directory",
        "Default folder for this agent's terminal and file tools. Blank uses the active workspace.",
        FieldKind::String,
    ),
    field(
        "desktop.repo_scan_enabled",
        "Repository scanning",
        "Allow Hermes Desktop to discover repositories under the configured roots.",
        FieldKind::Bool,
    ),
    field(
        "desktop.repo_scan_roots",
        "Repository scan roots",
        "Folders scanned for repositories, one per line.",
        FieldKind::List,
    ),
    field(
        "desktop.repo_scan_exclude_paths",
        "Repository scan exclusions",
        "Folder names or paths skipped during repository discovery, one per line.",
        FieldKind::List,
    ),
    select(
        "code_execution.mode",
        "Code execution mode",
        "How strictly executed code stays inside the current project.",
        CODE_EXEC_MODES,
    ),
    field(
        "terminal.persistent_shell",
        "Persistent shell",
        "Keep a long-lived shell session so working directory and environment persist between commands.",
        FieldKind::Bool,
    ),
    field(
        "terminal.env_passthrough",
        "Environment passthrough",
        "Environment variable names allowed through to the terminal, one per line.",
        FieldKind::List,
    ),
    field(
        "file_read_max_chars",
        "File read limit",
        "Maximum characters returned by a single file read.",
        FieldKind::Number,
    ),
];

pub const LIMIT_FIELDS: &[FieldSpec] = &[
    field(
        "agent.max_turns",
        "Max agent steps",
        "Most tool-calling turns before a run stops.",
        FieldKind::Number,
    ),
    field(
        "agent.api_max_retries",
        "API retries",
        "Retries allowed for transient provider API failures.",
        FieldKind::Number,
    ),
    select(
        "agent.service_tier",
        "Service tier",
        "Requested provider service tier for new chats.",
        SERVICE_TIERS,
    ),
    select(
        "agent.tool_use_enforcement",
        "Tool-use enforcement",
        "How strongly the agent is constrained to use available tools.",
        TOOL_ENFORCEMENT,
    ),
    select(
        "terminal.backend",
        "Execution backend",
        "Where terminal commands run.",
        TERMINAL_BACKENDS,
    ),
    field(
        "terminal.timeout",
        "Terminal timeout",
        "Seconds a single terminal command may run.",
        FieldKind::Number,
    ),
    field(
        "tool_output.max_bytes",
        "Tool output max bytes",
        "Largest tool output kept in a chat before truncation.",
        FieldKind::Number,
    ),
    field(
        "tool_output.max_lines",
        "Tool output max lines",
        "Largest number of lines kept from a tool result.",
        FieldKind::Number,
    ),
    field(
        "tool_output.max_line_length",
        "Tool output line length",
        "Maximum characters kept per line of tool output.",
        FieldKind::Number,
    ),
    field(
        "checkpoints.max_snapshots",
        "Max checkpoints",
        "Number of workspace checkpoints retained for rewind.",
        FieldKind::Number,
    ),
];

pub const SAFETY_FIELDS: &[FieldSpec] = &[
    select(
        "approvals.mode",
        "Approval mode",
        "When dangerous commands require an explicit approval.",
        APPROVAL_MODES,
    ),
    field(
        "approvals.timeout",
        "Approval timeout",
        "Seconds an approval prompt waits before expiring.",
        FieldKind::Number,
    ),
    field(
        "approvals.mcp_reload_confirm",
        "Confirm MCP reloads",
        "Ask before reloading MCP servers after their configuration changes.",
        FieldKind::Bool,
    ),
    field(
        "command_allowlist",
        "Command allowlist",
        "Command prefixes approved without asking, one per line.",
        FieldKind::List,
    ),
    field(
        "security.redact_secrets",
        "Redact secrets",
        "Hide detected secrets in logs and tool output.",
        FieldKind::Bool,
    ),
    field(
        "security.allow_private_urls",
        "Allow private URLs",
        "Let tools fetch loopback and private-network addresses.",
        FieldKind::Bool,
    ),
    field(
        "checkpoints.enabled",
        "Workspace checkpoints",
        "Snapshot files before edits so a turn can be rewound.",
        FieldKind::Bool,
    ),
];

pub fn is_config_section(section: AgentSection) -> bool {
    matches!(
        section,
        AgentSection::Chat
            | AgentSection::Memory
            | AgentSection::Workspace
            | AgentSection::Limits
            | AgentSection::Safety
    )
}

pub fn section_fields(section: AgentSection) -> &'static [FieldSpec] {
    match section {
        AgentSection::Chat => CHAT_FIELDS,
        AgentSection::Memory => MEMORY_FIELDS,
        AgentSection::Workspace => WORKSPACE_FIELDS,
        AgentSection::Limits => LIMIT_FIELDS,
        AgentSection::Safety => SAFETY_FIELDS,
        _ => &[],
    }
}

pub fn config_sections() -> [AgentSection; 5] {
    [
        AgentSection::Chat,
        AgentSection::Memory,
        AgentSection::Workspace,
        AgentSection::Limits,
        AgentSection::Safety,
    ]
}

pub fn all_fields() -> impl Iterator<Item = &'static FieldSpec> {
    config_sections().into_iter().flat_map(section_fields)
}

pub fn field_spec(key: &str) -> Option<&'static FieldSpec> {
    all_fields().find(|spec| spec.key == key)
}

pub fn effective_kind(spec: &FieldSpec, schema: Option<&ConfigFieldSchema>) -> FieldKind {
    match schema.and_then(|field| field.kind.as_deref()) {
        Some("boolean") => FieldKind::Bool,
        Some("number") => FieldKind::Number,
        Some("select") => FieldKind::Select,
        Some("list") => FieldKind::List,
        Some("text") => FieldKind::Text,
        Some("string") => FieldKind::String,
        _ => spec.kind,
    }
}

pub fn effective_description(spec: &FieldSpec, schema: Option<&ConfigFieldSchema>) -> String {
    schema
        .and_then(|field| field.description.as_deref())
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .unwrap_or(spec.description)
        .to_owned()
}

pub fn effective_options(spec: &FieldSpec, schema: Option<&ConfigFieldSchema>) -> Vec<String> {
    let from_schema: Vec<String> = schema
        .map(|field| {
            field
                .options
                .iter()
                .map(|option| match option {
                    Value::String(value) => value.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    if from_schema.is_empty() {
        spec.options
            .iter()
            .map(|option| (*option).to_owned())
            .collect()
    } else {
        from_schema
    }
}

pub fn field_widget_key(key: &str) -> String {
    format!("agent-config-{}", key.replace('.', "-"))
}

pub fn get_dotted<'a>(config: &'a Value, key: &str) -> Option<&'a Value> {
    let mut node = config;
    for part in key.split('.') {
        node = node.as_object()?.get(part)?;
    }
    Some(node)
}

fn insert_nested(map: &mut Map<String, Value>, parts: &[&str], value: Value) {
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.insert((*first).to_owned(), value);
        return;
    }
    match map.get_mut(*first) {
        Some(Value::Object(child)) => insert_nested(child, rest, value),
        _ => {
            let mut child = Map::new();
            insert_nested(&mut child, rest, value);
            map.insert((*first).to_owned(), Value::Object(child));
        }
    }
}

/// Build the deep-mergeable partial config object for the changed dotted keys.
pub fn nested_partial(updates: &[(String, Value)]) -> Value {
    let mut root = Map::new();
    for (key, value) in updates {
        let parts: Vec<&str> = key.split('.').collect();
        insert_nested(&mut root, &parts, value.clone());
    }
    Value::Object(root)
}

/// Set a dotted key in a JSON config document for demo/local state updates.
pub fn set_dotted(config: &mut Value, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    if let Value::Object(root) = config {
        insert_nested(root, &parts, value);
    }
}

pub fn value_bool(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

pub fn value_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

pub fn text_for_value(kind: FieldKind, value: Option<&Value>) -> String {
    match kind {
        FieldKind::Bool => {
            if value_bool(value) {
                "true".to_owned()
            } else {
                "false".to_owned()
            }
        }
        FieldKind::List => value
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| match item {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        FieldKind::Number => match value {
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        },
        FieldKind::Select | FieldKind::String | FieldKind::Text => value_string(value),
    }
}

pub fn parse_text(kind: FieldKind, text: &str, label: &str) -> Result<Value, String> {
    match kind {
        FieldKind::Number => {
            let trimmed = text.trim();
            if let Ok(integer) = trimmed.parse::<i64>() {
                Ok(json!(integer))
            } else if let Ok(float) = trimmed.parse::<f64>()
                && float.is_finite()
            {
                Ok(json!(float))
            } else {
                Err(format!("Enter a number for {label}."))
            }
        }
        FieldKind::List => Ok(Value::Array(
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| Value::String(line.to_owned()))
                .collect(),
        )),
        FieldKind::Select | FieldKind::String | FieldKind::Text => {
            Ok(Value::String(text.to_owned()))
        }
        FieldKind::Bool => Err(format!("{label} is a toggle, not text.")),
    }
}

/// Demo fixture config covering every curated agent field; no secrets.
pub fn demo_config() -> Value {
    json!({
        "display": {
            "personality": "default",
            "show_reasoning": true
        },
        "timezone": "UTC",
        "agent": {
            "image_input_mode": "auto",
            "max_turns": 90,
            "api_max_retries": 3,
            "service_tier": "normal",
            "tool_use_enforcement": "auto"
        },
        "memory": {
            "memory_enabled": true,
            "user_profile_enabled": true,
            "memory_char_limit": 2200,
            "user_char_limit": 1375,
            "provider": ""
        },
        "context": {
            "engine": "default"
        },
        "compression": {
            "enabled": true,
            "threshold": 0.85,
            "target_ratio": 0.2,
            "protect_last_n": 20
        },
        "terminal": {
            "cwd": "~/projects",
            "persistent_shell": true,
            "env_passthrough": ["PATH", "HOME"],
            "backend": "local",
            "timeout": 180
        },
        "code_execution": {
            "mode": "project"
        },
        "file_read_max_chars": 100000,
        "desktop": {
            "repo_scan_enabled": true,
            "repo_scan_roots": ["~/projects"],
            "repo_scan_exclude_paths": ["node_modules", ".git"]
        },
        "tool_output": {
            "max_bytes": 50000,
            "max_lines": 2000,
            "max_line_length": 2000
        },
        "checkpoints": {
            "max_snapshots": 20,
            "enabled": true
        },
        "approvals": {
            "mode": "smart",
            "timeout": 60,
            "mcp_reload_confirm": true
        },
        "command_allowlist": ["git status", "ls"],
        "security": {
            "redact_secrets": true,
            "allow_private_urls": false
        }
    })
}

/// Demo schema mirroring the gateway's `/api/config/schema` metadata for curated fields.
pub fn demo_schema() -> ConfigSchemaResponse {
    let mut fields = Map::new();
    for spec in all_fields() {
        let mut entry = Map::new();
        entry.insert(
            "type".to_owned(),
            Value::String(spec.kind.schema_name().to_owned()),
        );
        entry.insert(
            "description".to_owned(),
            Value::String(spec.description.to_owned()),
        );
        if !spec.options.is_empty() {
            entry.insert("options".to_owned(), json!(spec.options));
        }
        fields.insert(spec.key.to_owned(), Value::Object(entry));
    }
    ConfigSchemaResponse {
        fields,
        category_order: vec![
            "general".to_owned(),
            "agent".to_owned(),
            "memory".to_owned(),
            "terminal".to_owned(),
            "security".to_owned(),
        ],
    }
}
