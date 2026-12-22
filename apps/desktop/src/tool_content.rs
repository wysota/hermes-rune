//! Extract the expanded content of one agent action (tool call): terminal command/output,
//! image-analysis image + text, or a generic result body.

use hermes_protocol::Entry;
use serde_json::Value;

const MAX_BODY_CHARS: usize = 20_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionContent {
    pub command: Option<String>,
    pub exit_code: Option<i64>,
    pub output: Option<String>,
    pub stderr: Option<String>,
    pub image_source: Option<String>,
    pub analysis: Option<String>,
    pub error: Option<String>,
    pub body: Option<String>,
}

impl ActionContent {
    pub fn has_content(&self) -> bool {
        self.command
            .as_ref()
            .is_some_and(|text| !text.trim().is_empty())
            || self.exit_code.is_some()
            || self
                .output
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            || self
                .stderr
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            || self
                .image_source
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            || self
                .analysis
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            || self
                .error
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
            || self
                .body
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty())
    }
}

pub fn action_content(entry: &Entry) -> ActionContent {
    if entry.role != hermes_protocol::EntryRole::Tool {
        return ActionContent::default();
    }
    let args_value = entry.args.as_ref().map(parse_json_string);
    let result_value = entry.result.as_ref().map(parse_json_string);
    let args = args_value.as_ref();
    let result = result_value.as_ref();
    let tool = entry.tool_name.as_deref().unwrap_or("");
    let is_terminal = matches!(tool, "terminal" | "execute_code" | "shell" | "bash");
    let is_vision =
        tool == "vision_analyze" || tool == "video_analyze" || tool.starts_with("vision_");

    let mut content = ActionContent {
        error: entry
            .error
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
        ..ActionContent::default()
    };

    if is_terminal {
        content.command = string_field(args, &["command", "code", "cmd", "script"])
            .or_else(|| string_field(args, &["context", "preview"]))
            .or_else(|| {
                entry
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            });
        if let Some(result) = result {
            content.exit_code = number_field(result, &["exit_code", "returncode", "return_code"]);
            content.output = string_field(Some(result), &["stdout", "output", "result"])
                .or_else(|| lines_field(result))
                .or_else(|| match result {
                    Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
                    _ => None,
                });
            content.stderr = string_field(Some(result), &["stderr"]);
            if content.error.is_none() {
                content.error = string_field(Some(result), &["error", "message"])
                    .filter(|_| !is_success(result));
            }
        }
        if content.output.is_none() && !entry.text.trim().is_empty() {
            content.output = Some(entry.text.clone());
        }
    } else if is_vision {
        content.image_source = image_candidate(args, result);
        content.analysis = result
            .and_then(|value| {
                string_field(
                    Some(value),
                    &[
                        "analysis",
                        "description",
                        "summary",
                        "content",
                        "text",
                        "message",
                    ],
                )
            })
            .or_else(|| {
                result.and_then(|value| match value {
                    Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
                    _ => None,
                })
            })
            .or_else(|| (!entry.text.trim().is_empty()).then(|| entry.text.clone()));
        if content.error.is_none()
            && let Some(result) = result
        {
            content.error = string_field(Some(result), &["error"]).or_else(|| {
                (result.get("success").and_then(Value::as_bool) == Some(false))
                    .then(|| string_field(Some(result), &["message", "detail"]).unwrap_or_default())
                    .filter(|text| !text.is_empty())
            });
        }
    } else {
        content.image_source = image_candidate(args, result);
        content.body = result.and_then(generic_result_text);
        if content.body.is_none() && !entry.text.trim().is_empty() {
            content.body = Some(entry.text.clone());
        }
        if content.error.is_none()
            && let Some(result) = result
        {
            content.error =
                string_field(Some(result), &["error", "message"]).filter(|_| !is_success(result));
        }
    }

    if let Some(output) = content.output.take() {
        content.output = Some(clamp_text(output));
    }
    if let Some(stderr) = content.stderr.take() {
        content.stderr = Some(clamp_text(stderr));
    }
    if let Some(analysis) = content.analysis.take() {
        content.analysis = Some(clamp_text(analysis));
    }
    if let Some(body) = content.body.take() {
        content.body = Some(clamp_text(body));
    }
    if let Some(error) = content.error.take() {
        content.error = Some(clamp_text(error));
    }
    content
}

pub fn image_source(entry: &Entry) -> Option<String> {
    action_content(entry).image_source
}

fn parse_json_string(value: &Value) -> Value {
    if let Value::String(text) = value {
        let trimmed = text.trim();
        if (trimmed.starts_with('{') || trimmed.starts_with('['))
            && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
        {
            return parsed;
        }
    }
    value.clone()
}

fn string_field(value: Option<&Value>, keys: &[&str]) -> Option<String> {
    let object = value?.as_object()?;
    for key in keys {
        if let Some(text) = object.get(*key).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn number_field(value: &Value, keys: &[&str]) -> Option<i64> {
    let object = value.as_object()?;
    for key in keys {
        if let Some(number) = object.get(*key).and_then(Value::as_i64) {
            return Some(number);
        }
        if let Some(number) = object.get(*key).and_then(Value::as_f64)
            && number.is_finite()
        {
            return Some(number.round() as i64);
        }
    }
    None
}

fn lines_field(value: &Value) -> Option<String> {
    let lines = value.as_object()?.get("lines")?.as_array()?;
    let joined: Vec<&str> = lines.iter().filter_map(Value::as_str).collect();
    (!joined.is_empty()).then(|| joined.join("\n"))
}

fn is_success(value: &Value) -> bool {
    value.get("success").and_then(Value::as_bool) == Some(true)
        || value.get("ok").and_then(Value::as_bool) == Some(true)
}

fn image_candidate(args: Option<&Value>, result: Option<&Value>) -> Option<String> {
    let direct = string_field(
        result,
        &[
            "image_url",
            "host_image",
            "image_path",
            "screenshot_path",
            "agent_visible_image",
            "path",
            "url",
            "file",
            "filepath",
        ],
    )
    .or_else(|| {
        string_field(
            args,
            &[
                "image_url",
                "host_image",
                "image_path",
                "agent_visible_image",
                "path",
                "url",
                "image",
                "file",
                "filepath",
            ],
        )
    })?;
    let lower = direct.to_ascii_lowercase();
    if lower.starts_with("data:image/")
        || crate::media::is_image_path(&direct)
        || lower.contains(".png")
        || lower.contains(".jpg")
        || lower.contains(".jpeg")
        || lower.contains(".webp")
        || lower.contains(".gif")
    {
        Some(direct)
    } else {
        None
    }
}

fn generic_result_text(result: &Value) -> Option<String> {
    if let Some(text) = string_field(
        Some(result),
        &[
            "analysis", "content", "text", "markdown", "body", "summary", "message", "output",
            "stdout", "result", "data",
        ],
    ) {
        return Some(text);
    }
    match result {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
        Value::Null => None,
        Value::Array(items) if items.is_empty() => None,
        Value::Object(map) if map.is_empty() => None,
        other => serde_json::to_string_pretty(other).ok(),
    }
}

fn clamp_text(text: String) -> String {
    if text.chars().count() <= MAX_BODY_CHARS {
        return text;
    }
    let mut out: String = text.chars().take(MAX_BODY_CHARS).collect();
    out.push_str("\n… truncated");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_protocol::{EntryRole, EntryStatus};
    use serde_json::json;

    fn tool_entry(tool: &str, args: Option<Value>, result: Option<Value>) -> Entry {
        Entry {
            id: "t1".to_owned(),
            role: EntryRole::Tool,
            text: String::new(),
            title: Some(tool.to_owned()),
            detail: None,
            tool_name: Some(tool.to_owned()),
            args,
            tool_call_id: Some("t1".to_owned()),
            result,
            error: None,
            status: EntryStatus::Done,
            streaming: false,
            timestamp: None,
            finished_at: None,
            row_id: None,
            attachments: Vec::new(),
            attachment_previews: Vec::new(),
            notice: None,
            reactions: Vec::new(),
            interrupted: false,
            retry_prompt: None,
        }
    }

    #[test]
    fn parses_terminal_command_output_and_exit_code() {
        let entry = tool_entry(
            "terminal",
            Some(json!({"command": "curl -sL example.com"})),
            Some(json!({"stdout": "200 image/jpeg 812476", "stderr": "warn", "exit_code": 0})),
        );
        let content = action_content(&entry);
        assert_eq!(content.command.as_deref(), Some("curl -sL example.com"));
        assert_eq!(content.output.as_deref(), Some("200 image/jpeg 812476"));
        assert_eq!(content.stderr.as_deref(), Some("warn"));
        assert_eq!(content.exit_code, Some(0));
    }

    #[test]
    fn parses_vision_analysis_and_embedded_image() {
        let entry = tool_entry(
            "vision_analyze",
            Some(json!({"image_url": "/tmp/starship.jpg", "question": "What is this?"})),
            Some(json!({"success": true, "analysis": "A rocket lifting off."})),
        );
        let content = action_content(&entry);
        assert_eq!(content.image_source.as_deref(), Some("/tmp/starship.jpg"));
        assert_eq!(content.analysis.as_deref(), Some("A rocket lifting off."));
        assert!(content.has_content());
    }

    #[test]
    fn parses_json_string_results_and_generic_payloads() {
        let entry = tool_entry(
            "read_file",
            Some(json!({"path": "/tmp/notes.txt"})),
            Some(Value::String(r#"{"content":"hello\nworld"}"#.to_owned())),
        );
        let content = action_content(&entry);
        assert_eq!(content.body.as_deref(), Some("hello\nworld"));
    }

    #[test]
    fn parses_vision_analysis_from_gateway_json_string_result() {
        // The real gateway/REST shape: tool result serialized as an indented JSON string.
        let entry = tool_entry(
            "vision_analyze",
            Some(json!({"image_url": "/tmp/starship.jpg", "question": "What is this?"})),
            Some(Value::String(
                "{\n  \"success\": true,\n  \"analysis\": \"A rocket lifting off.\"\n}".to_owned(),
            )),
        );
        let content = action_content(&entry);
        assert_eq!(content.image_source.as_deref(), Some("/tmp/starship.jpg"));
        assert_eq!(content.analysis.as_deref(), Some("A rocket lifting off."));
        assert!(content.error.is_none());
        assert!(content.has_content());
    }
}
