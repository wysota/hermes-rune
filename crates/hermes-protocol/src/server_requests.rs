//! Server→client request cards beyond approval/clarify and helpers for their answers.
//!
//! The gateway sends a JSON-RPC request (with an id) and waits for the client's JSON-RPC result.
//! Known card-like methods are routed to the UI; anything unknown is refused with `-32601` by
//! [`crate::client`]. This module keeps the supported method list, a normalized card description
//! for rendering, and exact result shapes for the methods whose contracts are known.

use serde_json::{Value, json};

use crate::model::CapabilitiesResult;

/// Server→client requests this client can route to the UI and answer.
pub const SUPPORTED_SERVER_REQUESTS: &[&str] = &[
    "approval",
    "setup",
    "setup_beat",
    "connection",
    "plugin",
    "plugin.request",
    "secret",
    "sudo",
    "vault.unlock_prompt",
    "vault.save_login",
    "vault.code",
    "theme.apply",
    "theme.pick",
    "clarify",
    "terminal.read",
    "preview.read",
];

/// True when `method` is a server→client request this client knows how to present and answer.
pub fn is_supported_server_request(method: &str) -> bool {
    SUPPORTED_SERVER_REQUESTS.contains(&method)
}

/// Intersect the gateway's advertised `server_requests` capability with the methods this client
/// can actually answer, in stable sorted order.
pub fn negotiated_server_requests(capabilities: &CapabilitiesResult) -> Vec<String> {
    let mut names: Vec<String> = capabilities
        .server_requests
        .iter()
        .filter(|name| is_supported_server_request(name))
        .cloned()
        .collect();
    names.sort();
    names.dedup();
    names
}

/// True when the gateway advertised `method` and this client supports it.
pub fn server_request_negotiated(capabilities: &CapabilitiesResult, method: &str) -> bool {
    is_supported_server_request(method)
        && capabilities
            .server_requests
            .iter()
            .any(|name| name == method || name == "*")
}

/// UI-facing description of one supported server→client request card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRequestOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRequestCard {
    pub method: String,
    pub title: String,
    pub prompt: String,
    pub detail: Option<String>,
    pub placeholder: String,
    pub secret: bool,
    pub submit_label: String,
    pub cancel_label: String,
    /// Structured choices (setup beat card.options and theme accents/layouts).
    pub options: Vec<ServerRequestOption>,
    /// Setup beat or theme picker kind used to shape the answer contract.
    pub answer_kind: Option<String>,
}

fn parse_options(value: Option<&Value>) -> Vec<ServerRequestOption> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match item {
                    Value::Object(map) => {
                        let id = map
                            .get("id")
                            .and_then(Value::as_str)
                            .or_else(|| map.get("value").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|value| !value.is_empty())?;
                        let label = map
                            .get("label")
                            .and_then(Value::as_str)
                            .or_else(|| map.get("name").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .unwrap_or(id);
                        Some(ServerRequestOption {
                            id: id.to_owned(),
                            label: label.to_owned(),
                        })
                    }
                    Value::String(value) if !value.trim().is_empty() => Some(ServerRequestOption {
                        id: value.trim().to_owned(),
                        label: value.trim().to_owned(),
                    }),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

impl ServerRequestCard {
    /// Build a card description from the request method and params. Unknown methods still get a
    /// readable fallback, but callers should gate on [`is_supported_server_request`].
    pub fn from_params(method: &str, params: &Value) -> Self {
        let method = method.trim();
        let text = |key: &str| {
            params
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let mut options: Vec<ServerRequestOption> = Vec::new();
        let mut answer_kind: Option<String> = None;
        let (title, prompt, detail, placeholder, secret, submit_label, cancel_label) = match method
        {
            "setup_beat" | "setup" => {
                let beat = text("beat").unwrap_or_else(|| "setup".to_owned());
                let prompt = text("question")
                    .or_else(|| Some(format!("Setup: {}", humanize(&beat))))
                    .unwrap_or_default();
                options = parse_options(
                    params
                        .get("card")
                        .and_then(|card| card.get("options"))
                        .or_else(|| params.get("options")),
                );
                if !options.is_empty() {
                    answer_kind = Some(beat.clone());
                }
                let detail = params
                    .get("card")
                    .filter(|value| !value.is_null())
                    .map(pretty_json);
                (
                    "SETUP".to_owned(),
                    prompt,
                    detail,
                    if options.is_empty() {
                        "Optional response (JSON or text)…".to_owned()
                    } else {
                        "Optional response (or pick an option)…".to_owned()
                    },
                    false,
                    "Continue".to_owned(),
                    "Skip".to_owned(),
                )
            }
            "connection" => {
                let prompt = text("message")
                    .or_else(|| text("label"))
                    .or_else(|| text("name"))
                    .or_else(|| Some("A gateway connection needs your confirmation.".to_owned()))
                    .unwrap_or_default();
                let mut rest = params.clone();
                if let Some(object) = rest.as_object_mut() {
                    object.remove("session_id");
                }
                let detail = (!rest.is_null()
                    && !rest.as_object().is_some_and(|object| object.is_empty()))
                .then(|| pretty_json(&rest));
                (
                    "CONNECTION REQUEST".to_owned(),
                    prompt,
                    detail,
                    "Optional value for the gateway…".to_owned(),
                    false,
                    "Send".to_owned(),
                    "Decline".to_owned(),
                )
            }
            "plugin.request" | "plugin" => {
                let plugin = text("plugin");
                let name = text("name");
                let prompt = match (plugin, name) {
                    (Some(plugin), Some(name)) => format!("Plugin `{plugin}` asks: {name}"),
                    (Some(plugin), None) => format!("Plugin `{plugin}` asks the desktop."),
                    (None, Some(name)) => name,
                    (None, None) => "A plugin asks the desktop for an answer.".to_owned(),
                };
                let detail = params
                    .get("payload")
                    .filter(|value| !value.is_null())
                    .map(pretty_json);
                (
                    "PLUGIN REQUEST".to_owned(),
                    prompt,
                    detail,
                    "Response value (JSON or text; empty = null)…".to_owned(),
                    false,
                    "Send".to_owned(),
                    "Decline".to_owned(),
                )
            }
            "secret" => {
                let var = text("env_var");
                let prompt = text("prompt")
                    .or_else(|| var.as_ref().map(|var| format!("Enter value for {var}")))
                    .unwrap_or_else(|| "Enter the requested secret.".to_owned());
                let detail = var.map(|var| format!("Environment variable: {var}"));
                (
                    "SECRET REQUIRED".to_owned(),
                    prompt,
                    detail,
                    "Enter secret (leave empty to skip)…".to_owned(),
                    true,
                    "Save".to_owned(),
                    "Skip".to_owned(),
                )
            }
            "sudo" => {
                let prompt = text("prompt")
                    .or_else(|| text("command").map(|command| format!("Password for: {command}")))
                    .unwrap_or_else(|| "Enter your password.".to_owned());
                let detail = text("command");
                (
                    "PASSWORD REQUIRED".to_owned(),
                    prompt,
                    detail,
                    "Enter password (leave empty to skip)…".to_owned(),
                    true,
                    "Send".to_owned(),
                    "Skip".to_owned(),
                )
            }
            "vault.unlock_prompt" => {
                let name = text("display_name").or_else(|| text("backend"));
                let prompt = name
                    .as_ref()
                    .map(|name| format!("Unlock {name} for this session."))
                    .unwrap_or_else(|| "Enter the vault master password.".to_owned());
                (
                    "UNLOCK VAULT".to_owned(),
                    prompt,
                    None,
                    "Enter password (leave empty to skip)…".to_owned(),
                    true,
                    "Unlock".to_owned(),
                    "Skip".to_owned(),
                )
            }
            "vault.save_login" => {
                let origin = text("origin");
                let site = text("site");
                let prompt = match (origin, site) {
                    (Some(origin), Some(site)) => format!("Save login for {site} ({origin})"),
                    (Some(origin), None) => format!("Save login for {origin}"),
                    (None, Some(site)) => format!("Save login for {site}"),
                    _ => "Save a login in the vault.".to_owned(),
                };
                (
                    "SAVE LOGIN".to_owned(),
                    prompt,
                    None,
                    "JSON {\"identifier\":\"…\",\"password\":\"…\"}…".to_owned(),
                    true,
                    "Save".to_owned(),
                    "Skip".to_owned(),
                )
            }
            "vault.code" => {
                let site = text("site");
                let prompt = site
                    .as_ref()
                    .map(|site| format!("Enter the one-time code for {site}."))
                    .unwrap_or_else(|| "Enter the one-time verification code.".to_owned());
                let detail = text("hint").map(|hint| format!("Hint: {hint}"));
                (
                    "VERIFICATION CODE".to_owned(),
                    prompt,
                    detail,
                    "Enter code (leave empty to skip)…".to_owned(),
                    false,
                    "Send".to_owned(),
                    "Skip".to_owned(),
                )
            }
            "theme.pick" => {
                let picker = text("picker").unwrap_or_else(|| "accent".to_owned());
                let (title, prompt, choices) = match picker.as_str() {
                    "layout" => (
                        "PICK LAYOUT".to_owned(),
                        "Choose a layout.".to_owned(),
                        vec![
                            ServerRequestOption {
                                id: "sidebar-left".to_owned(),
                                label: "Basic".to_owned(),
                            },
                            ServerRequestOption {
                                id: "terminal-deck".to_owned(),
                                label: "Elite".to_owned(),
                            },
                        ],
                    ),
                    _ => (
                        "PICK ACCENT".to_owned(),
                        "Choose an accent color.".to_owned(),
                        vec![
                            ServerRequestOption {
                                id: "theme".to_owned(),
                                label: "Theme default".to_owned(),
                            },
                            ServerRequestOption {
                                id: "mono".to_owned(),
                                label: "Mono".to_owned(),
                            },
                            ServerRequestOption {
                                id: "green".to_owned(),
                                label: "GitHub green".to_owned(),
                            },
                            ServerRequestOption {
                                id: "cyan".to_owned(),
                                label: "Cyber cyan".to_owned(),
                            },
                            ServerRequestOption {
                                id: "nous".to_owned(),
                                label: "Nous blue".to_owned(),
                            },
                            ServerRequestOption {
                                id: "violet".to_owned(),
                                label: "Ultraviolet".to_owned(),
                            },
                            ServerRequestOption {
                                id: "pink".to_owned(),
                                label: "Barbie pink".to_owned(),
                            },
                            ServerRequestOption {
                                id: "red".to_owned(),
                                label: "Electric red".to_owned(),
                            },
                            ServerRequestOption {
                                id: "orange".to_owned(),
                                label: "Safety orange".to_owned(),
                            },
                        ],
                    ),
                };
                options = choices;
                answer_kind = Some(format!("theme:{picker}"));
                (
                    title,
                    prompt,
                    None,
                    "Or type your own answer…".to_owned(),
                    false,
                    "Apply".to_owned(),
                    "Cancel".to_owned(),
                )
            }
            "theme.apply" => {
                let summary = ["accent", "mode", "layout"]
                    .into_iter()
                    .filter_map(|key| text(key).map(|value| format!("{key}: {value}")))
                    .collect::<Vec<_>>()
                    .join(", ");
                let prompt = if summary.is_empty() {
                    "Apply the requested theme?".to_owned()
                } else {
                    format!("Apply theme ({summary})?")
                };
                (
                    "APPLY THEME".to_owned(),
                    prompt,
                    None,
                    "Optional note sent as value…".to_owned(),
                    false,
                    "Apply".to_owned(),
                    "Skip".to_owned(),
                )
            }
            other => (
                format!("SERVER REQUEST: {}", other.to_ascii_uppercase()),
                text("question")
                    .or_else(|| text("message"))
                    .or_else(|| text("prompt"))
                    .unwrap_or_else(|| format!("Gateway requested `{other}`.")),
                Some(pretty_json(params)),
                "Value to send back…".to_owned(),
                false,
                "Send".to_owned(),
                "Skip".to_owned(),
            ),
        };
        Self {
            method: method.to_owned(),
            title,
            prompt,
            detail,
            placeholder,
            secret,
            submit_label,
            cancel_label,
            options,
            answer_kind,
        }
    }

    /// Shape the JSON-RPC result for a card, honoring a picked option when present.
    pub fn answer(&self, input: &str, choice: Option<&str>, cancelled: bool) -> Value {
        if let Some(kind) = self.answer_kind.as_deref() {
            if let Some(picker) = kind.strip_prefix("theme:") {
                if cancelled {
                    return json!({"cancelled": true});
                }
                if let Some(choice) = choice.map(str::trim).filter(|choice| !choice.is_empty()) {
                    return if picker == "layout" {
                        json!({"picked": {"layout": choice}})
                    } else if choice == "theme" {
                        json!({"picked": {"accent": null}})
                    } else {
                        json!({"picked": {"accent": choice}})
                    };
                }
                let said = input.trim();
                return if said.is_empty() {
                    json!({"cancelled": true})
                } else {
                    json!({"said": said})
                };
            }
            if self.method == "setup_beat" || self.method == "setup" {
                if cancelled {
                    return json!({});
                }
                if let Some(choice) = choice.map(str::trim).filter(|choice| !choice.is_empty()) {
                    let key = match kind {
                        "layout" | "tour" | "build" => kind,
                        _ => "value",
                    };
                    return json!({"answer": {key: choice}});
                }
            }
        }
        server_request_answer(&self.method, input, cancelled)
    }
}

/// Build the JSON-RPC result for a supported server→client request.
///
/// `input` is the exact text the user typed (not trimmed for secrets/passwords); `cancelled` sends
/// the method's documented skip/decline shape (an empty value for prompts, `{}` for setup,
/// `{ok:false,error:"cancelled"}` for plugins).
pub fn server_request_answer(method: &str, input: &str, cancelled: bool) -> Value {
    match method.trim() {
        "plugin.request" | "plugin" => {
            if cancelled {
                return json!({"ok": false, "error": "cancelled"});
            }
            let value = if input.trim().is_empty() {
                Value::Null
            } else {
                serde_json::from_str(input.trim()).unwrap_or_else(|_| json!(input))
            };
            json!({"ok": true, "value": value})
        }
        "setup_beat" => {
            if cancelled || input.trim().is_empty() {
                return json!({});
            }
            let trimmed = input.trim();
            if trimmed.starts_with('{')
                && let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed)
            {
                return Value::Object(object);
            }
            json!({"said": input})
        }
        "setup" | "connection" => {
            json!({"value": if cancelled { "" } else { input }})
        }
        // Sudo, secret, vault prompts and theme.apply all use ValueResult {value: str}.
        _ => json!({"value": if cancelled { "" } else { input }}),
    }
}

fn humanize(value: &str) -> String {
    value
        .split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn pretty_json(value: &Value) -> String {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    const MAX_CHARS: usize = 2000;
    if text.chars().count() <= MAX_CHARS {
        text
    } else {
        let mut clipped: String = text.chars().take(MAX_CHARS).collect();
        clipped.push_str("\n…");
        clipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_requests_include_card_families_and_reject_unknown() {
        for method in [
            "approval",
            "setup",
            "setup_beat",
            "connection",
            "plugin",
            "plugin.request",
            "secret",
            "sudo",
            "vault.unlock_prompt",
            "vault.save_login",
            "vault.code",
            "theme.apply",
            "theme.pick",
            "clarify",
        ] {
            assert!(is_supported_server_request(method), "missing {method}");
        }
        assert!(!is_supported_server_request("future.unknown"));
    }

    #[test]
    fn device_preview_act_and_window_requests_stay_refused() {
        // The gateway asks the desktop for these (HER-209). terminal.read and preview.read are
        // answered from the active buffers (HER-296); the rest must keep getting method-not-found.
        assert!(is_supported_server_request("terminal.read"));
        assert!(is_supported_server_request("preview.read"));
        for method in [
            "device.authorize",
            "device.exec",
            "device.cancel",
            "device.release",
            "preview.act",
            "window.read",
        ] {
            assert!(
                !is_supported_server_request(method),
                "{method} must stay refused"
            );
        }
    }

    #[test]
    fn cards_extract_prompt_details_and_secret_flags() {
        let secret = ServerRequestCard::from_params(
            "secret",
            &json!({"session_id":"rt-1","env_var":"API_KEY","prompt":"Paste your API key"}),
        );
        assert_eq!(secret.title, "SECRET REQUIRED");
        assert_eq!(secret.prompt, "Paste your API key");
        assert_eq!(
            secret.detail.as_deref(),
            Some("Environment variable: API_KEY")
        );
        assert!(secret.secret);

        let plugin = ServerRequestCard::from_params(
            "plugin.request",
            &json!({"session_id":"rt-1","plugin":"weather","name":"forecast","payload":{"city":"Gdańsk"}}),
        );
        assert_eq!(plugin.title, "PLUGIN REQUEST");
        assert!(plugin.prompt.contains("weather") && plugin.prompt.contains("forecast"));
        assert!(plugin.detail.as_deref().unwrap_or("").contains("Gdańsk"));
        assert!(!plugin.secret);

        let setup = ServerRequestCard::from_params(
            "setup_beat",
            &json!({"session_id":"rt-1","beat":"layout","question":"Pick layout","card":{"options":[{"id":"split","label":"Split"}]}}),
        );
        assert_eq!(setup.title, "SETUP");
        assert_eq!(setup.prompt, "Pick layout");
        assert!(setup.detail.as_deref().unwrap_or("").contains("Split"));
        assert_eq!(setup.options.len(), 1);
        assert_eq!(setup.options[0].id, "split");
        assert_eq!(setup.options[0].label, "Split");
        assert_eq!(
            setup.answer("", Some("split"), false),
            json!({"answer": {"layout": "split"}})
        );
        assert_eq!(setup.answer("", None, true), json!({}));

        let theme = ServerRequestCard::from_params(
            "theme.pick",
            &json!({"session_id":"rt-1","picker":"accent"}),
        );
        assert_eq!(theme.title, "PICK ACCENT");
        assert_eq!(theme.options.first().map(|o| o.id.as_str()), Some("theme"));
        assert!(theme.options.iter().any(|o| o.id == "nous"));
        assert_eq!(
            theme.answer("", Some("nous"), false),
            json!({"picked": {"accent": "nous"}})
        );
        assert_eq!(
            theme.answer("", Some("theme"), false),
            json!({"picked": {"accent": null}})
        );
        assert_eq!(theme.answer("", None, true), json!({"cancelled": true}));
        assert_eq!(
            theme.answer("something warm", None, false),
            json!({"said": "something warm"})
        );
        let layout = ServerRequestCard::from_params(
            "theme.pick",
            &json!({"session_id":"rt-1","picker":"layout"}),
        );
        assert_eq!(
            layout.answer("", Some("terminal-deck"), false),
            json!({"picked": {"layout": "terminal-deck"}})
        );
    }

    #[test]
    fn answers_match_value_plugin_setup_and_cancel_shapes() {
        assert_eq!(
            server_request_answer("secret", "s3cret", false),
            json!({"value":"s3cret"})
        );
        assert_eq!(server_request_answer("sudo", "", true), json!({"value":""}));
        assert_eq!(
            server_request_answer("plugin.request", r#"{"x":1}"#, false),
            json!({"ok":true,"value":{"x":1}})
        );
        assert_eq!(
            server_request_answer("plugin.request", "raw", false),
            json!({"ok":true,"value":"raw"})
        );
        assert_eq!(
            server_request_answer("plugin.request", "raw", true),
            json!({"ok":false,"error":"cancelled"})
        );
        assert_eq!(server_request_answer("setup_beat", "", false), json!({}));
        assert_eq!(
            server_request_answer("setup_beat", r#"{"answer":{"layout":"split"}}"#, false),
            json!({"answer":{"layout":"split"}})
        );
        assert_eq!(
            server_request_answer("setup_beat", "Ada", false),
            json!({"said":"Ada"})
        );
        assert_eq!(
            server_request_answer("connection", "ok", false),
            json!({"value":"ok"})
        );
    }

    #[test]
    fn negotiated_capabilities_intersect_supported_methods() {
        let caps = CapabilitiesResult {
            server_requests: vec![
                "approval".to_owned(),
                "secret".to_owned(),
                "future.unknown".to_owned(),
                "secret".to_owned(),
            ],
            ..CapabilitiesResult::default()
        };
        assert_eq!(negotiated_server_requests(&caps), ["approval", "secret"]);
        assert!(server_request_negotiated(&caps, "secret"));
        assert!(!server_request_negotiated(&caps, "setup"));
        assert!(!server_request_negotiated(&caps, "future.unknown"));
    }
}
