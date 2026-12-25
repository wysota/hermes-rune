//! Pure transcript model for the Rune client. The UI renders [`Entry`] values; gateway events and
//! durable history are reduced here so the behaviour can be tested without a window or network.

use serde_json::Value;

use crate::model::{GatewayEvent, TranscriptMessage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryRole {
    User,
    Assistant,
    Reasoning,
    Tool,
    /// Gateway-authored background-process completion (stored as a synthetic user turn).
    Process,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryStatus {
    Done,
    Running,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryNotice {
    AsyncDelegation,
    ModelSwitch,
    AutoContinue,
    PersonalitySwitch,
    FailedTurn,
    ContentRefused,
    PluginCard,
    Steer,
    SlashStatus,
    ReviewNote,
    AgentMessage,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: String,
    pub role: EntryRole,
    pub text: String,
    /// Tool display name or a notice heading. `None` for chat turns.
    pub title: Option<String>,
    /// Secondary tool line (context, arguments preview, completion summary).
    pub detail: Option<String>,
    /// Tool registry name (`terminal`, `vision_analyze`, ...), when known.
    pub tool_name: Option<String>,
    /// Tool arguments as sent by the model, when the gateway included them.
    pub args: Option<Value>,
    /// Provider tool-call id, used to pair projected history rows with their stored result.
    pub tool_call_id: Option<String>,
    /// Full tool result payload (string or JSON), when available.
    pub result: Option<Value>,
    /// Tool failure text, when reported separately.
    pub error: Option<String>,
    pub status: EntryStatus,
    pub streaming: bool,
    /// Start timestamp in Unix seconds when known (history rows or live event arrival).
    pub timestamp: Option<f64>,
    /// Completion timestamp for a tool action when known.
    pub finished_at: Option<f64>,
    /// Durable transcript row id (history rows and user submits) — the target for rewind/edit.
    pub row_id: Option<i64>,
    /// Attachment labels shown with a user turn.
    pub attachments: Vec<String>,
    /// Media-store preview keys parallel to `attachments` (empty string for non-image files).
    /// Local image attachments keep their decoded preview here so the sent user bubble can
    /// render the image instead of only a filename chip.
    pub attachment_previews: Vec<String>,
    /// Special rendering for machine-authored transcript notices.
    pub notice: Option<EntryNotice>,
    /// Reaction emoji stored on the durable row.
    pub reactions: Vec<String>,
    /// The durable row says the reply was interrupted.
    pub interrupted: bool,
    /// Prompt resubmitted by a failed-turn card's inline retry action.
    pub retry_prompt: Option<String>,
}

impl Entry {
    fn chat(id: String, role: EntryRole, text: String, timestamp: Option<f64>) -> Self {
        Self {
            id,
            role,
            text,
            title: None,
            detail: None,
            tool_name: None,
            args: None,
            tool_call_id: None,
            result: None,
            error: None,
            status: EntryStatus::Done,
            streaming: false,
            timestamp,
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
}

/// One consecutive run of tool actions in the transcript, with the time the agent spent on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolGroup {
    pub start: usize,
    /// Exclusive end index into [`Timeline::entries`].
    pub end: usize,
    pub started_at: Option<f64>,
    pub duration_seconds: Option<f64>,
    pub running: bool,
}

type MissingUserRow = (String, Vec<String>, Vec<String>, Option<i64>, Option<f64>);

/// One conversation's rendered timeline plus the delivery cursor for the in-flight reply.
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    entries: Vec<Entry>,
    streaming_index: Option<usize>,
    reasoning_index: Option<usize>,
    live_turn_id: Option<String>,
    next_local_id: u64,
}

impl Timeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming_index.is_some()
    }

    /// The latest human prompt, unless gateway-initiated work arrived after it. A background
    /// notice is a turn boundary: edit/regenerate/undo must not reach back across it and rewrite
    /// an earlier human message.
    pub fn last_editable_prompt_index(&self) -> Option<usize> {
        let index = self
            .entries
            .iter()
            .rposition(|entry| entry.role == EntryRole::User)?;
        (!self.entries[index + 1..]
            .iter()
            .any(|entry| entry.role == EntryRole::Process))
        .then_some(index)
    }

    /// The consecutive agent-work run (tool actions and thoughts) starting at `start`,
    /// including its duration when the entries carry timestamps. Returns `None` when `start`
    /// is not a tool or reasoning entry.
    pub fn tool_group_at(&self, start: usize) -> Option<ToolGroup> {
        if !is_work_role(self.entries.get(start)?.role) {
            return None;
        }
        let mut end = start + 1;
        while end < self.entries.len() && is_work_role(self.entries[end].role) {
            end += 1;
        }
        let group = &self.entries[start..end];
        let running = group.iter().any(|entry| {
            entry.status == EntryStatus::Running
                || (entry.role == EntryRole::Reasoning && entry.streaming)
        });
        let started_at = group.iter().find_map(|entry| entry.timestamp);
        let mut finished_at = group
            .iter()
            .rev()
            .find_map(|entry| entry.finished_at.or(entry.timestamp));
        // A history group with only one timestamp can end at the following assistant row's
        // timestamp so a single-action history group still reports a duration.
        let reached_end =
            started_at.is_some_and(|start| finished_at.is_none_or(|finish| finish <= start));
        if group.iter().all(|entry| entry.finished_at.is_none())
            && reached_end
            && let Some(next) = self
                .entries
                .get(end)
                .filter(|entry| entry.role == EntryRole::Assistant)
                .and_then(|entry| entry.finished_at.or(entry.timestamp))
            && finished_at.is_none_or(|current| next > current)
        {
            finished_at = Some(next);
        }
        let duration_seconds = if running {
            None
        } else {
            started_at
                .zip(finished_at)
                .filter(|(start, end)| end >= start)
                .map(|(start, end)| end - start)
        };
        Some(ToolGroup {
            start,
            end,
            started_at,
            duration_seconds,
            running,
        })
    }

    /// Every consecutive tool-action run in transcript order.
    pub fn tool_groups(&self) -> Vec<ToolGroup> {
        let mut groups = Vec::new();
        let mut index = 0;
        while index < self.entries.len() {
            if let Some(group) = self.tool_group_at(index) {
                index = group.end;
                groups.push(group);
            } else {
                index += 1;
            }
        }
        groups
    }

    /// Replace the timeline with a durable transcript. Assistant rows keep their reasoning as
    /// separate thought entries and empty assistant rows are skipped; tool rows become compact
    /// tool entries. Machine notices, async results and marker-laden prompts are normalised to the
    /// same presentation the live client would have shown.
    pub fn load_history(&mut self, messages: &[TranscriptMessage]) {
        self.entries.clear();
        self.streaming_index = None;
        self.reasoning_index = None;
        self.live_turn_id = None;
        let mut last_user_prompt: Option<String> = None;
        // Index of the assistant bubble that most recently ended with an interrupted mark. A
        // continuing assistant bubble clears it; a visible user/system/tool row keeps it.
        let mut stopped_bubble: Option<usize> = None;
        let mut generated_images: Vec<String> = Vec::new();
        for message in messages {
            if crate::markers::metadata_bool(message.display_metadata.as_ref(), "model_only") {
                continue;
            }
            let Some(projection) = transcript_projection(message) else {
                continue;
            };
            let role = message.role.as_str();
            let text = projection.raw;
            let visible = projection.visible;
            let meta = message.display_metadata.as_ref();
            let display_kind = if projection.cleared_hidden {
                None
            } else {
                message.display_kind.as_deref()
            };
            let display_kind = display_kind.or_else(|| {
                if role == "user"
                    && text
                        .trim_start()
                        .starts_with("[System note: Your previous turn was interrupted mid-run")
                {
                    Some("auto_continue")
                } else if role == "assistant"
                    && matches!(
                        text.trim(),
                        "Your request was not processed. Send it again if you still want me to carry it out."
                            | "This turn did not complete. Some actions may already have run; verify their effects before resending."
                            | "An automated delivery was interrupted and was not run again. Some actions may already have run; verify their effects."
                    )
                {
                    Some("failed_turn")
                } else {
                    None
                }
            });
            if role != "assistant" {
                stopped_bubble = None;
            }

            if let Some(kind) = display_kind {
                match kind {
                    "process_complete" => {
                        if let Some(notice) =
                            crate::notice::process_notice(display_kind, meta, &visible)
                        {
                            let id = self.push_process_notice(
                                notice.title,
                                notice.report,
                                message.timestamp,
                            );
                            self.set_entry_row_id(&id, message.row_id);
                            self.apply_message_metadata(&id, message);
                            continue;
                        }
                    }
                    "async_delegation_complete" => {
                        let title = crate::markers::metadata_str(meta, "display_text")
                            .or_else(|| {
                                let count = crate::markers::metadata_value(meta, "task_count")
                                    .and_then(|value| value.as_i64())
                                    .or_else(|| {
                                        crate::markers::metadata_value(meta, "count")
                                            .and_then(|value| value.as_i64())
                                    })
                                    .map(|count| count.max(0) as usize)
                                    .or_else(|| {
                                        crate::markers::metadata_value(meta, "tasks")
                                            .and_then(|value| value.as_array().map(Vec::len))
                                    });
                                count.map(|count| {
                                    if count == 1 {
                                        "1 background agent finished".to_owned()
                                    } else {
                                        format!("{count} background agents finished")
                                    }
                                })
                            })
                            .unwrap_or_else(|| "background agent work finished".to_owned());
                        let report = crate::markers::async_result_body(&text)
                            .or_else(|| crate::markers::async_result_body(&visible))
                            .unwrap_or_else(|| visible.clone());
                        let id = self.push_process_notice(title, report, message.timestamp);
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::AsyncDelegation);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    "model_switch" => {
                        let id = self.push_message(
                            EntryRole::System,
                            "model changed".to_owned(),
                            message.timestamp,
                        );
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::ModelSwitch);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    "auto_continue" => {
                        let id = self.push_message(
                            EntryRole::System,
                            "resumed interrupted turn".to_owned(),
                            message.timestamp,
                        );
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::AutoContinue);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    "personality_switch" => {
                        let id = self.push_message(
                            EntryRole::System,
                            "personality changed".to_owned(),
                            message.timestamp,
                        );
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::PersonalitySwitch);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    "failed_turn" => {
                        let error = crate::markers::metadata_str(meta, "error")
                            .or_else(|| crate::markers::metadata_str(meta, "error_surface"))
                            .unwrap_or_else(|| {
                                if visible.trim().is_empty() {
                                    "Hermes reported an error.".to_owned()
                                } else {
                                    visible.trim().to_owned()
                                }
                            });
                        let surface = crate::markers::metadata_value(meta, "error_surface")
                            .and_then(|value| {
                                let code =
                                    value.get("code").and_then(Value::as_str).map(str::to_owned);
                                let detail = value
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                match (code, detail) {
                                    (Some(code), Some(detail)) => Some(format!("{code}: {detail}")),
                                    (Some(code), None) => Some(code),
                                    (None, Some(detail)) => Some(detail),
                                    _ => None,
                                }
                            });
                        let retry_prompt = if visible.contains("Send it again") {
                            last_user_prompt.clone()
                        } else {
                            None
                        };
                        let id = self.push_message(
                            EntryRole::System,
                            visible.trim().to_owned(),
                            message.timestamp,
                        );
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::FailedTurn);
                            entry.title = Some("Turn failed".to_owned());
                            entry.error = Some(error);
                            entry.detail = surface;
                            entry.status = EntryStatus::Failed;
                            entry.retry_prompt = retry_prompt;
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    "content_refused" => {
                        let notice = crate::markers::metadata_value(meta, "content_refused")
                            .and_then(|value| {
                                value
                                    .get("notice")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or_else(|| {
                                "This message was refused by the model's safety filter.".to_owned()
                            });
                        let id = self.push_message(
                            EntryRole::System,
                            visible.trim().to_owned(),
                            message.timestamp,
                        );
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::ContentRefused);
                            entry.detail = Some(notice);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    "plugin_card" => {
                        let card = crate::markers::metadata_value(meta, "plugin_card");
                        let card_text =
                            crate::markers::metadata_str(meta, "display_text").or_else(|| {
                                card.as_ref()
                                    .and_then(|value| value.get("text"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            });
                        let directive_name = card
                            .as_ref()
                            .and_then(|value| value.pointer("/directive/name"))
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let title = directive_name.or_else(|| {
                            card.as_ref()
                                .and_then(|value| value.get("plugin_id"))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        });
                        let body = card_text.unwrap_or_else(|| visible.clone());
                        let id = self.push_message(EntryRole::System, body, message.timestamp);
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::PluginCard);
                            entry.title = title;
                            entry.result = card;
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    _ => {}
                }
            }

            match role {
                "user" => {
                    if crate::markers::hidden_user_text(&visible) {
                        continue;
                    }
                    if let Some((sender, body)) = crate::markers::parse_agent_message(&visible) {
                        let id = self.push_message(EntryRole::System, body, message.timestamp);
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::AgentMessage);
                            entry.title = Some(sender);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    if visible.trim_start().starts_with("[ASYNC DELEGATION") {
                        let title = crate::markers::metadata_str(meta, "display_text")
                            .unwrap_or_else(|| "background agent work finished".to_owned());
                        let report = crate::markers::async_result_body(&visible)
                            .unwrap_or_else(|| visible.clone());
                        let id = self.push_process_notice(title, report, message.timestamp);
                        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                            entry.notice = Some(EntryNotice::AsyncDelegation);
                        }
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    if let Some(notice) =
                        crate::notice::process_notice(display_kind, meta, &visible)
                    {
                        let id = self.push_process_notice(
                            notice.title,
                            notice.report,
                            message.timestamp,
                        );
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        continue;
                    }
                    let parsed = crate::markers::parse_user_prompt(&visible);
                    if parsed.text.is_empty() && parsed.attachments.is_empty() {
                        continue;
                    }
                    last_user_prompt = (!parsed.text.is_empty()).then(|| parsed.text.clone());
                    let id = self.push_message(EntryRole::User, parsed.text, message.timestamp);
                    if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                        entry.attachments = parsed.attachments;
                        entry.attachment_previews = parsed.previews;
                    }
                    self.set_entry_row_id(&id, message.row_id);
                    self.apply_message_metadata(&id, message);
                }
                "assistant" => {
                    let interrupted = crate::markers::metadata_bool(meta, "interrupted");
                    let reasoning = transcript_reasoning_text(message);
                    if !reasoning.trim().is_empty() {
                        let id = format!("history-{:03}", self.entries.len());
                        self.entries.push(Entry {
                            id,
                            role: EntryRole::Reasoning,
                            text: reasoning,
                            title: None,
                            detail: None,
                            tool_name: None,
                            args: None,
                            tool_call_id: None,
                            result: None,
                            error: None,
                            status: EntryStatus::Done,
                            streaming: false,
                            timestamp: message.timestamp,
                            finished_at: None,
                            row_id: None,
                            attachments: Vec::new(),
                            attachment_previews: Vec::new(),
                            notice: None,
                            reactions: Vec::new(),
                            interrupted: false,
                            retry_prompt: None,
                        });
                    }
                    let text = if generated_images.is_empty() {
                        text
                    } else {
                        crate::markers::strip_generated_image_echoes(&text, &generated_images)
                    };
                    if !text.trim().is_empty() {
                        // A new reply bubble continues the reply: a stopped mark on the older
                        // bubble no longer ended the message.
                        if let Some(previous) = stopped_bubble.take()
                            && let Some(entry) = self.entries.get_mut(previous)
                        {
                            entry.interrupted = false;
                        }
                        let id = self.push_message(EntryRole::Assistant, text, message.timestamp);
                        self.set_entry_row_id(&id, message.row_id);
                        self.apply_message_metadata(&id, message);
                        if interrupted {
                            stopped_bubble = self
                                .entries
                                .iter()
                                .rposition(|entry| entry.role == EntryRole::Assistant);
                        }
                    } else if interrupted {
                        // An empty assistant row closing a stopped turn lends its mark to the
                        // reply bubble it closes.
                        if let Some(index) = self
                            .entries
                            .iter()
                            .rposition(|entry| entry.role == EntryRole::Assistant)
                        {
                            self.entries[index].interrupted = true;
                            stopped_bubble = Some(index);
                        }
                    } else {
                        stopped_bubble = None;
                    }
                }
                "tool" => {
                    let title = message
                        .labels
                        .iter()
                        .find_map(|label| non_empty(Some(label.text.as_str())))
                        .or_else(|| non_empty(message.context.as_deref()))
                        .or_else(|| non_empty(message.name.as_deref()))
                        .unwrap_or_else(|| "Tool".to_owned());
                    let title_text = title.clone();
                    let detail = non_empty(message.context.as_deref())
                        .filter(|context| context.as_str() != title_text.as_str())
                        .or_else(|| non_empty(message.name.as_deref()));
                    let tool_name = non_empty(message.name.as_deref());
                    let mut entry = Entry {
                        id: format!("history-{:03}", self.entries.len()),
                        role: EntryRole::Tool,
                        text: String::new(),
                        title: Some(title),
                        detail,
                        tool_name,
                        args: message.args.clone(),
                        tool_call_id: message.tool_call_id.clone(),
                        result: message.content.clone().or_else(|| {
                            (!text.trim().is_empty()).then(|| Value::String(text.clone()))
                        }),
                        error: None,
                        status: EntryStatus::Done,
                        streaming: false,
                        timestamp: message.timestamp,
                        finished_at: None,
                        row_id: message.row_id,
                        attachments: Vec::new(),
                        attachment_previews: Vec::new(),
                        notice: None,
                        reactions: Vec::new(),
                        interrupted: false,
                        retry_prompt: None,
                    };
                    // Some backends put a short preview in the row text itself.
                    if !text.trim().is_empty()
                        && text.chars().count() <= 180
                        && !text.contains('\n')
                    {
                        entry.text = text;
                    }
                    let id = entry.id.clone();
                    if message.name.as_deref() == Some("image_generate") {
                        for source in crate::markers::generated_image_sources(entry.result.as_ref())
                        {
                            if !generated_images.contains(&source) {
                                generated_images.push(source);
                            }
                        }
                    }
                    self.entries.push(entry);
                    self.apply_message_metadata(&id, message);
                }
                "system" if !text.trim().is_empty() => {
                    let marker = crate::markers::parse_system_marker(&visible);
                    let (body, title, detail, notice) = match marker {
                        Some(crate::markers::SystemMarker::Slash { command, output }) => {
                            (output, Some(command), None, Some(EntryNotice::SlashStatus))
                        }
                        Some(crate::markers::SystemMarker::Steer { text }) => {
                            (text, None, None, Some(EntryNotice::Steer))
                        }
                        Some(crate::markers::SystemMarker::Review { label, detail }) => {
                            (detail, Some(label), None, Some(EntryNotice::ReviewNote))
                        }
                        None => (text.clone(), None, None, None),
                    };
                    let id = self.push_message(EntryRole::System, body, message.timestamp);
                    if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                        entry.title = title;
                        entry.detail = detail;
                        entry.notice = notice;
                    }
                    self.set_entry_row_id(&id, message.row_id);
                    self.apply_message_metadata(&id, message);
                }
                _ => {}
            }
        }
    }

    fn apply_message_metadata(&mut self, id: &str, message: &TranscriptMessage) {
        let meta = message.display_metadata.as_ref();
        let reactions = crate::markers::metadata_value(meta, "reactions")
            .and_then(|value| {
                value.as_array().map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            item.get("emoji")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|emoji| !emoji.is_empty())
                                .map(str::to_owned)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .unwrap_or_default();
        let interrupted = crate::markers::metadata_bool(meta, "interrupted");
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            if !reactions.is_empty() {
                entry.reactions = reactions;
            }
            if interrupted {
                entry.interrupted = true;
            }
        }
    }

    /// Show a user turn immediately after the composer accepts it. Returns the entry id so the UI
    /// can mark it failed or remove it when admission reports an error.
    pub fn add_user_message(&mut self, text: &str, timestamp: Option<f64>) -> String {
        self.push_message(EntryRole::User, text.to_owned(), timestamp)
    }

    pub fn add_user_message_with_attachments(
        &mut self,
        text: &str,
        attachments: Vec<String>,
        attachment_previews: Vec<String>,
        timestamp: Option<f64>,
    ) -> String {
        let id = self.push_message(EntryRole::User, text.to_owned(), timestamp);
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.attachments = attachments;
            entry.attachment_previews = attachment_previews;
        }
        id
    }

    pub fn set_entry_row_id(&mut self, id: &str, row_id: Option<i64>) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.row_id = row_id;
        }
    }

    /// Merge visible user prompts from a durable transcript snapshot into the live timeline without
    /// disturbing streaming assistant/tool entries. Used when another client submits a prompt into
    /// the selected session: the gateway streams the reply but never sends the user's own row as an
    /// event, so the prompt has to be picked up from stored history. Returns true when entries were
    /// inserted.
    pub fn merge_user_messages(
        &mut self,
        messages: &[TranscriptMessage],
        insert_at: Option<usize>,
    ) -> bool {
        let mut missing: Vec<MissingUserRow> = Vec::new();
        for message in messages {
            if message.role != "user"
                || crate::markers::metadata_bool(message.display_metadata.as_ref(), "model_only")
            {
                continue;
            }
            let Some(projection) = transcript_projection(message) else {
                continue;
            };
            let display_kind = if projection.cleared_hidden {
                None
            } else {
                message.display_kind.as_deref()
            };
            if matches!(
                display_kind,
                Some(
                    "hidden"
                        | "model_switch"
                        | "auto_continue"
                        | "personality_switch"
                        | "failed_turn"
                        | "content_refused"
                        | "plugin_card"
                        | "process_complete"
                        | "async_delegation_complete"
                )
            ) {
                continue;
            }
            let visible = projection.visible;
            if crate::markers::hidden_user_text(&visible) {
                continue;
            }
            let parsed = crate::markers::parse_user_prompt(&visible);
            if crate::notice::process_notice(
                display_kind,
                message.display_metadata.as_ref(),
                &visible,
            )
            .is_some()
                || crate::markers::parse_agent_message(&visible).is_some()
                || visible.trim_start().starts_with("[ASYNC DELEGATION")
            {
                continue;
            }
            if parsed.text.trim().is_empty() && parsed.attachments.is_empty() {
                continue;
            }
            let row_id = message.row_id;
            let exists = if row_id.is_some() {
                self.entries
                    .iter()
                    .any(|entry| entry.role == EntryRole::User && entry.row_id == row_id)
            } else {
                self.entries.iter().any(|entry| {
                    entry.role == EntryRole::User
                        && entry.row_id.is_none()
                        && entry.text == parsed.text
                })
            };
            if !exists {
                missing.push((
                    parsed.text,
                    parsed.attachments,
                    parsed.previews,
                    row_id,
                    message.timestamp,
                ));
            }
        }
        if missing.is_empty() {
            return false;
        }
        let start = insert_at
            .unwrap_or(self.entries.len())
            .min(self.entries.len());
        for (offset, (text, attachments, previews, row_id, timestamp)) in
            missing.into_iter().enumerate()
        {
            let index = start + offset;
            let id = self.next_id("user");
            let mut entry = Entry::chat(id, EntryRole::User, text, timestamp);
            entry.row_id = row_id;
            entry.attachments = attachments;
            entry.attachment_previews = previews;
            self.entries.insert(index, entry);
            if let Some(streaming) = self.streaming_index.as_mut()
                && index <= *streaming
            {
                *streaming += 1;
            }
            if let Some(reasoning) = self.reasoning_index.as_mut()
                && index <= *reasoning
            {
                *reasoning += 1;
            }
        }
        true
    }

    /// Attach tool results from raw REST transcript rows to tool entries whose compact history
    /// projection omitted their content. Live results already present are never overwritten.
    pub fn apply_tool_results(&mut self, messages: &[TranscriptMessage]) -> bool {
        let mut changed = false;
        for message in messages {
            if message.role != "tool" {
                continue;
            }
            let Some(content) = message.content.as_ref().filter(|value| !value.is_null()) else {
                continue;
            };
            let call_id = non_empty(message.tool_call_id.as_deref());
            let row_id = message.row_id;
            let name = non_empty(message.name.as_deref());
            let Some(entry) = self.entries.iter_mut().find(|entry| {
                entry.role == EntryRole::Tool
                    && entry.result.is_none()
                    && ((call_id.is_some() && entry.tool_call_id.as_deref() == call_id.as_deref())
                        || (row_id.is_some() && entry.row_id == row_id))
            }) else {
                continue;
            };
            entry.result = Some(content.clone());
            changed = true;
            if entry.tool_name.is_none()
                && let Some(name) = name
            {
                entry.tool_name = Some(name);
                changed = true;
            }
            if entry.row_id.is_none()
                && let Some(row_id) = row_id
            {
                entry.row_id = Some(row_id);
                changed = true;
            }
        }
        changed
    }

    /// Drop every entry from `index` onward (used after a committed rewind).
    pub fn truncate_from(&mut self, index: usize) {
        self.entries.truncate(index);
        self.streaming_index = self.streaming_index.filter(|&entry| entry < index);
        self.reasoning_index = self.reasoning_index.filter(|&entry| entry < index);
    }

    pub fn remove_entry(&mut self, id: &str) {
        if let Some(index) = self.entries.iter().position(|entry| entry.id == id) {
            self.entries.remove(index);
            self.reindex_streaming(index);
        }
    }

    pub fn mark_entry_failed(&mut self, id: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.status = EntryStatus::Failed;
        }
    }

    /// Add a local notice (connection loss, unsupported request, ...). Not part of durable history.
    pub fn push_notice(&mut self, text: impl Into<String>) {
        let id = self.next_id("notice");
        self.entries.push(Entry {
            id,
            role: EntryRole::System,
            text: text.into(),
            title: None,
            detail: None,
            tool_name: None,
            args: None,
            tool_call_id: None,
            result: None,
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
        });
    }

    /// Close any open assistant or reasoning segment. A later delta opens a new segment.
    pub fn finalize_streaming(&mut self) {
        self.finalize_assistant(None);
        self.finalize_reasoning(None);
    }

    fn finalize_assistant(&mut self, now: Option<f64>) {
        let Some(index) = self.streaming_index.take() else {
            return;
        };
        let remove = match self.entries.get_mut(index) {
            Some(entry) => {
                entry.streaming = false;
                entry.finished_at = entry.finished_at.or(now);
                // A turn that produced no text (only tool calls, or a cancelled reply) leaves
                // no empty bubble behind.
                entry.text.trim().is_empty()
            }
            None => return,
        };
        if remove {
            self.entries.remove(index);
            self.reindex_streaming(index);
        }
    }

    fn finalize_reasoning(&mut self, now: Option<f64>) {
        let Some(index) = self.reasoning_index.take() else {
            return;
        };
        let remove = match self.entries.get_mut(index) {
            Some(entry) => {
                entry.streaming = false;
                entry.finished_at = entry.finished_at.or(now);
                entry.text.trim().is_empty()
            }
            None => return,
        };
        if remove {
            self.entries.remove(index);
            self.reindex_streaming(index);
        }
    }

    /// Reduce one gateway event. The caller is responsible for checking that the event belongs
    /// to the currently displayed session before calling this.
    pub fn apply_event(&mut self, event: &GatewayEvent) {
        self.apply_event_at(event, None);
    }

    /// Reduce one gateway event, stamping entries with the local arrival time `now` (Unix
    /// seconds) so live tool groups can report how long the agent worked.
    pub fn apply_event_at(&mut self, event: &GatewayEvent, now: Option<f64>) {
        let payload = &event.payload;
        match event.kind.as_str() {
            "message.start" => {
                let turn_id = str_field(payload, "turn_id");
                if let Some(turn_id) = turn_id.as_deref()
                    && self.live_turn_id.as_deref() == Some(turn_id)
                {
                    // A re-sent start of the turn already streaming (reconnect replay or a
                    // superseded attempt) must not split the reply or duplicate its notice.
                    return;
                }
                // A new segment begins. Any unclosed previous segment must not absorb new text.
                self.finalize_assistant(now);
                self.finalize_reasoning(now);
                self.live_turn_id = turn_id;
                if let Some(notice) = crate::notice::process_notice_from_event(payload) {
                    self.push_process_notice(notice.title, notice.report, now);
                }
            }
            "message.delta" => {
                if let Some(text) = payload.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    self.append_delta(text, now);
                }
            }
            "reasoning.delta" => {
                if let Some(text) = payload.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    self.append_reasoning_delta(text, now);
                }
            }
            "reasoning.available" => {
                if let Some(text) = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    self.set_reasoning_summary(text, now);
                }
            }
            "message.complete" => {
                self.finalize_reasoning(now);
                let final_text = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty());
                if let Some(text) = final_text {
                    if let Some(index) = self.streaming_index {
                        if let Some(entry) = self.entries.get_mut(index) {
                            entry.text = text.to_owned();
                            entry.finished_at = now;
                        }
                        self.finalize_assistant(now);
                    } else {
                        let _ = self.push_message(EntryRole::Assistant, text.to_owned(), now);
                    }
                } else {
                    self.finalize_assistant(now);
                }
            }
            "tool.start" => {
                self.finalize_assistant(now);
                self.finalize_reasoning(now);
                let tool_id = str_field(payload, "tool_id")
                    .or_else(|| str_field(payload, "tool_call_id"))
                    .unwrap_or_else(|| self.next_id("tool"));
                let name = str_field(payload, "name")
                    .or_else(|| str_field(payload, "tool_name"))
                    .unwrap_or_else(|| "tool".to_owned());
                let args = payload
                    .get("args")
                    .or_else(|| payload.get("arguments"))
                    .cloned();
                let title = str_field(payload, "context")
                    .or_else(|| {
                        payload
                            .get("labels")
                            .and_then(Value::as_array)
                            .and_then(|labels| {
                                labels.iter().find_map(|label| {
                                    non_empty(label.get("text").and_then(Value::as_str))
                                })
                            })
                    })
                    .unwrap_or_else(|| name.clone());
                let detail = non_empty(payload.get("preview").and_then(Value::as_str))
                    .or_else(|| str_field(payload, "args_text"))
                    .or_else(|| (title != name).then_some(name.clone()));
                if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == tool_id) {
                    entry.title = Some(title);
                    entry.detail = detail;
                    entry.tool_name = Some(name);
                    if entry.tool_call_id.is_none() {
                        entry.tool_call_id = Some(tool_id.clone());
                    }
                    entry.args = args.or(entry.args.take());
                    entry.status = EntryStatus::Running;
                    entry.timestamp = entry.timestamp.or(now);
                    entry.finished_at = None;
                } else {
                    self.entries.push(Entry {
                        id: tool_id.clone(),
                        role: EntryRole::Tool,
                        text: String::new(),
                        title: Some(title),
                        detail,
                        tool_name: Some(name),
                        args,
                        tool_call_id: Some(tool_id.clone()),
                        result: None,
                        error: None,
                        status: EntryStatus::Running,
                        streaming: false,
                        timestamp: now,
                        finished_at: None,
                        row_id: None,
                        attachments: Vec::new(),
                        attachment_previews: Vec::new(),
                        notice: None,
                        reactions: Vec::new(),
                        interrupted: false,
                        retry_prompt: None,
                    });
                }
            }
            "tool.progress" => {
                let Some(tool_id) =
                    str_field(payload, "tool_id").or_else(|| str_field(payload, "tool_call_id"))
                else {
                    return;
                };
                if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == tool_id) {
                    if let Some(message) = str_field(payload, "message") {
                        entry.detail = Some(message);
                    } else if let Some(percent) = payload.get("percent").and_then(Value::as_i64) {
                        entry.detail = Some(format!("{percent}%"));
                    }
                    entry.status = EntryStatus::Running;
                    entry.timestamp = entry.timestamp.or(now);
                }
            }
            "tool.complete" => {
                let Some(tool_id) =
                    str_field(payload, "tool_id").or_else(|| str_field(payload, "tool_call_id"))
                else {
                    return;
                };
                let error = str_field(payload, "error");
                let status = if payload
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || payload.get("error").is_some_and(|value| !value.is_null())
                {
                    EntryStatus::Failed
                } else {
                    EntryStatus::Done
                };
                let args = payload
                    .get("args")
                    .or_else(|| payload.get("arguments"))
                    .cloned();
                let result = payload.get("result").cloned().or_else(|| {
                    payload
                        .get("result_text")
                        .filter(|value| !value.is_null())
                        .cloned()
                });
                let summary = str_field(payload, "summary")
                    .or_else(|| str_field(payload, "result_text").map(|text| clip(&text, 280)))
                    .or_else(|| str_field(payload, "context"));
                let name = str_field(payload, "name").or_else(|| str_field(payload, "tool_name"));
                if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == tool_id) {
                    if let Some(name) = name {
                        entry.tool_name = Some(name);
                    }
                    if entry.tool_call_id.is_none() {
                        entry.tool_call_id = Some(tool_id.clone());
                    }
                    if let Some(args) = args {
                        entry.args = Some(args);
                    }
                    if let Some(result) = result {
                        entry.result = Some(result);
                    }
                    if let Some(error) = error {
                        entry.error = Some(error);
                    }
                    entry.status = status;
                    if let Some(summary) = summary
                        && !summary.trim().is_empty()
                    {
                        entry.text = summary;
                    }
                    entry.timestamp = entry.timestamp.or(now);
                    entry.finished_at = entry.finished_at.or(now);
                } else {
                    let name = name.unwrap_or_else(|| "Tool".to_owned());
                    self.entries.push(Entry {
                        id: tool_id.clone(),
                        role: EntryRole::Tool,
                        text: summary.unwrap_or_default(),
                        title: Some(name.clone()),
                        detail: None,
                        tool_name: Some(name),
                        args,
                        tool_call_id: Some(tool_id.clone()),
                        result,
                        error,
                        status,
                        streaming: false,
                        timestamp: now,
                        finished_at: now,
                        row_id: None,
                        attachments: Vec::new(),
                        attachment_previews: Vec::new(),
                        notice: None,
                        reactions: Vec::new(),
                        interrupted: false,
                        retry_prompt: None,
                    });
                }
            }
            "error" => {
                self.finalize_assistant(now);
                self.finalize_reasoning(now);
                let text = str_field(payload, "message")
                    .or_else(|| str_field(payload, "error"))
                    .unwrap_or_else(|| "Hermes reported an error.".to_owned());
                self.push_notice(text);
            }
            _ => {}
        }
    }

    fn append_delta(&mut self, delta: &str, now: Option<f64>) {
        self.finalize_reasoning(now);
        if let Some(index) = self.streaming_index
            && let Some(entry) = self.entries.get_mut(index)
        {
            entry.text.push_str(delta);
            return;
        }
        let id = self.next_id("assistant");
        self.entries.push(Entry {
            id,
            role: EntryRole::Assistant,
            text: delta.to_owned(),
            title: None,
            detail: None,
            tool_name: None,
            args: None,
            tool_call_id: None,
            result: None,
            error: None,
            status: EntryStatus::Done,
            streaming: true,
            timestamp: now,
            finished_at: None,
            row_id: None,
            attachments: Vec::new(),
            attachment_previews: Vec::new(),
            notice: None,
            reactions: Vec::new(),
            interrupted: false,
            retry_prompt: None,
        });
        self.streaming_index = Some(self.entries.len() - 1);
    }

    fn append_reasoning_delta(&mut self, delta: &str, now: Option<f64>) {
        if let Some(index) = self.reasoning_index
            && let Some(entry) = self.entries.get_mut(index)
        {
            entry.text.push_str(delta);
            if entry.timestamp.is_none() {
                entry.timestamp = now;
            }
            return;
        }
        self.finalize_assistant(now);
        let id = self.next_id("reasoning");
        self.entries.push(Entry {
            id,
            role: EntryRole::Reasoning,
            text: delta.to_owned(),
            title: None,
            detail: None,
            tool_name: None,
            args: None,
            tool_call_id: None,
            result: None,
            error: None,
            status: EntryStatus::Done,
            streaming: true,
            timestamp: now,
            finished_at: None,
            row_id: None,
            attachments: Vec::new(),
            attachment_previews: Vec::new(),
            notice: None,
            reactions: Vec::new(),
            interrupted: false,
            retry_prompt: None,
        });
        self.reasoning_index = Some(self.entries.len() - 1);
    }

    fn set_reasoning_summary(&mut self, text: &str, now: Option<f64>) {
        if let Some(index) = self.reasoning_index {
            if let Some(entry) = self.entries.get_mut(index) {
                entry.text = text.to_owned();
                entry.timestamp = entry.timestamp.or(now);
            }
            return;
        }
        // A late replacement summary must not paint after answer text already started.
        if self
            .entries
            .last()
            .is_some_and(|entry| entry.role == EntryRole::Assistant && entry.streaming)
        {
            return;
        }
        self.finalize_assistant(now);
        let id = self.next_id("reasoning");
        self.entries.push(Entry {
            id,
            role: EntryRole::Reasoning,
            text: text.to_owned(),
            title: None,
            detail: None,
            tool_name: None,
            args: None,
            tool_call_id: None,
            result: None,
            error: None,
            status: EntryStatus::Done,
            streaming: true,
            timestamp: now,
            finished_at: None,
            row_id: None,
            attachments: Vec::new(),
            attachment_previews: Vec::new(),
            notice: None,
            reactions: Vec::new(),
            interrupted: false,
            retry_prompt: None,
        });
        self.reasoning_index = Some(self.entries.len() - 1);
    }

    fn push_process_notice(
        &mut self,
        title: String,
        report: String,
        timestamp: Option<f64>,
    ) -> String {
        let id = self.next_id("process");
        let mut entry = Entry::chat(id.clone(), EntryRole::Process, report, timestamp);
        entry.title = Some(title);
        self.entries.push(entry);
        id
    }

    fn push_message(&mut self, role: EntryRole, text: String, timestamp: Option<f64>) -> String {
        let prefix = match role {
            EntryRole::User => "user",
            EntryRole::Assistant => "assistant",
            EntryRole::Reasoning => "reasoning",
            EntryRole::Tool => "tool",
            EntryRole::Process => "process",
            EntryRole::System => "system",
        };
        let id = self.next_id(prefix);
        self.entries
            .push(Entry::chat(id.clone(), role, text, timestamp));
        id
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.next_local_id += 1;
        format!("{prefix}-local-{}", self.next_local_id)
    }

    fn reindex_streaming(&mut self, removed_index: usize) {
        self.streaming_index = match self.streaming_index {
            Some(index) if index >= removed_index => index.checked_sub(1),
            other => other,
        };
        self.reasoning_index = match self.reasoning_index {
            Some(index) if index >= removed_index => index.checked_sub(1),
            other => other,
        };
    }
}

fn is_work_role(role: EntryRole) -> bool {
    matches!(role, EntryRole::Tool | EntryRole::Reasoning)
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn str_field(value: &Value, field: &str) -> Option<String> {
    non_empty(value.get(field).and_then(Value::as_str))
}

fn clip(text: &str, max_chars: usize) -> String {
    let cleaned = text.trim();
    let mut out: String = cleaned.chars().take(max_chars).collect();
    if cleaned.chars().count() > max_chars {
        out.push('…');
    }
    out
}

struct TranscriptProjection {
    raw: String,
    visible: String,
    cleared_hidden: bool,
}

fn compressed_summary_flag(message: &TranscriptMessage) -> bool {
    message
        .compressed_summary
        .as_ref()
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || crate::markers::metadata_bool(message.display_metadata.as_ref(), "_compressed_summary")
}

/// Gateway `display_content` plus client-side compaction projection. Returns `None` for rows the
/// original Hermes desktop would not paint: hidden scaffolding, pure compaction handoffs,
/// continuation markers, and model-only micro-compaction copies.
fn transcript_projection(message: &TranscriptMessage) -> Option<TranscriptProjection> {
    use crate::markers::{CompactionProjection, project_compaction_text};

    let hidden = message.display_kind.as_deref() == Some("hidden");
    let flagged = compressed_summary_flag(message);
    let raw = transcript_text(message);
    let display_override = message
        .display_content
        .as_ref()
        .filter(|value| !value.is_null())
        .map(transcript_value_text);

    match project_compaction_text(&raw, flagged) {
        CompactionProjection::Hidden => {
            if hidden {
                return None;
            }
            let display = display_override?;
            if display.trim().is_empty() {
                return None;
            }
            match project_compaction_text(&display, false) {
                CompactionProjection::Hidden => None,
                CompactionProjection::Visible(text) => Some(TranscriptProjection {
                    raw: text.clone(),
                    visible: text,
                    cleared_hidden: false,
                }),
                CompactionProjection::NotCompaction => Some(TranscriptProjection {
                    raw: display.clone(),
                    visible: display,
                    cleared_hidden: false,
                }),
            }
        }
        CompactionProjection::Visible(unwrapped) => {
            let visible = match display_override {
                Some(display) if !display.trim().is_empty() => {
                    match project_compaction_text(&display, false) {
                        CompactionProjection::Hidden => unwrapped,
                        CompactionProjection::Visible(text) => text,
                        CompactionProjection::NotCompaction => display,
                    }
                }
                _ => unwrapped,
            };
            Some(TranscriptProjection {
                raw: visible.clone(),
                visible,
                cleared_hidden: hidden,
            })
        }
        CompactionProjection::NotCompaction => {
            if hidden {
                return None;
            }
            let visible = display_override.unwrap_or_else(|| transcript_text(message));
            match project_compaction_text(&visible, false) {
                CompactionProjection::Hidden => None,
                CompactionProjection::Visible(text) => Some(TranscriptProjection {
                    raw: text.clone(),
                    visible: text,
                    cleared_hidden: false,
                }),
                CompactionProjection::NotCompaction => Some(TranscriptProjection {
                    raw,
                    visible,
                    cleared_hidden: false,
                }),
            }
        }
    }
}

/// Text for a transcript row: `text` first, then common `content` encodings.
fn transcript_text(message: &TranscriptMessage) -> String {
    if let Some(text) = message.text.as_deref()
        && !text.trim().is_empty()
    {
        return text.to_owned();
    }
    message
        .content
        .as_ref()
        .map(transcript_value_text)
        .unwrap_or_default()
}

fn transcript_value_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                match part {
                    Value::String(text) => out.push_str(text),
                    Value::Object(map) => {
                        if let Some(text) = map.get("text").and_then(Value::as_str) {
                            out.push_str(text);
                        } else if let Some(text) = map.get("content").and_then(Value::as_str) {
                            out.push_str(text);
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn transcript_reasoning_text(message: &TranscriptMessage) -> String {
    if let Some(display) = message.display_reasoning.as_ref() {
        return reasoning_plain_value(display);
    }
    for value in [
        message.reasoning.as_ref(),
        message.reasoning_content.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let text = reasoning_plain_value(value);
        if !text.trim().is_empty() {
            return text;
        }
    }
    reasoning_details_text(message.reasoning_details.as_ref())
}

fn reasoning_plain_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(items) => {
            let mut parts: Vec<String> = Vec::new();
            for item in items {
                let part = reasoning_plain_value(item);
                if !part.is_empty() && !parts.contains(&part) {
                    parts.push(part);
                }
            }
            parts.join("\n\n")
        }
        Value::Object(map) => {
            for key in ["summary", "thinking", "content", "text"] {
                if let Some(text) = map
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    return text.to_owned();
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn reasoning_details_text(details: Option<&Value>) -> String {
    let Some(details) = details else {
        return String::new();
    };
    let parsed;
    let blocks = match details {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.starts_with('[') || trimmed.starts_with('{') {
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(value) => {
                        parsed = Some(value);
                        parsed.as_ref().unwrap_or(&Value::Null)
                    }
                    Err(_) => return String::new(),
                }
            } else {
                return trimmed.to_owned();
            }
        }
        other => other,
    };
    let mut parts = Vec::new();
    collect_reasoning_details(blocks, &mut parts, false);
    parts.join("\n\n")
}

fn collect_reasoning_details(node: &Value, parts: &mut Vec<String>, nested: bool) {
    match node {
        Value::Array(items) => {
            for item in items {
                collect_reasoning_details(item, parts, nested);
            }
        }
        Value::String(text) if !nested => {
            push_reasoning_part(parts, text);
        }
        Value::Object(map) => {
            let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
            if kind == "reasoning.summary" {
                if let Some(text) = map.get("summary").and_then(Value::as_str) {
                    push_reasoning_part(parts, text);
                }
            } else if kind == "reasoning.text" {
                if let Some(text) = map.get("text").and_then(Value::as_str) {
                    push_reasoning_part(parts, text);
                }
            } else if nested {
                if let Some(text) = map.get("thinking").and_then(Value::as_str) {
                    push_reasoning_part(parts, text);
                }
            } else {
                for key in ["summary", "thinking", "content", "text"] {
                    if let Some(text) = map.get(key).and_then(Value::as_str)
                        && push_reasoning_part(parts, text)
                    {
                        break;
                    }
                }
            }
            for (key, value) in map {
                if matches!(key.as_str(), "signature" | "projection" | "data" | "type") {
                    continue;
                }
                if value.is_array() || value.is_object() {
                    collect_reasoning_details(value, parts, true);
                }
            }
        }
        _ => {}
    }
}

fn push_reasoning_part(parts: &mut Vec<String>, text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || parts.iter().any(|part| part == text) {
        return false;
    }
    parts.push(text.to_owned());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, payload: Value) -> GatewayEvent {
        GatewayEvent::new(kind, Some("s1"), payload)
    }

    fn history() -> Vec<TranscriptMessage> {
        vec![
            serde_json::from_value(json!({"role":"user","text":"Hello","timestamp":1.0})).unwrap(),
            // Reasoning-only assistant rows carry no visible reply.
            serde_json::from_value(json!({"role":"assistant","text":"","reasoning":"thinking"})).unwrap(),
            serde_json::from_value(json!({"role":"tool","name":"read_file","context":"Read README","labels":[{"text":"Read · README"}]})).unwrap(),
            serde_json::from_value(json!({"role":"assistant","text":"## Answer\n\nIt works.","timestamp":2.0})).unwrap(),
        ]
    }

    #[test]
    fn history_keeps_reasoning_as_thoughts_and_summarizes_tools() {
        let mut timeline = Timeline::new();
        timeline.load_history(&history());
        let entries = timeline.entries();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].role, EntryRole::User);
        assert_eq!(entries[1].role, EntryRole::Reasoning);
        assert_eq!(entries[1].text, "thinking");
        assert!(!entries[1].streaming);
        assert_eq!(entries[2].role, EntryRole::Tool);
        assert_eq!(entries[2].title.as_deref(), Some("Read · README"));
        assert_eq!(entries[3].role, EntryRole::Assistant);
        assert!(entries[3].text.starts_with("## Answer"));
    }

    #[test]
    fn reasoning_deltas_stream_thoughts_around_tools_and_answers() {
        let mut timeline = Timeline::new();
        timeline.apply_event_at(&event("message.start", json!({})), Some(1.0));
        timeline.apply_event_at(
            &event("reasoning.delta", json!({"text": "I should "})),
            Some(2.0),
        );
        timeline.apply_event_at(
            &event("reasoning.delta", json!({"text": "check the files."})),
            Some(2.5),
        );
        let thought = &timeline.entries()[0];
        assert_eq!(thought.role, EntryRole::Reasoning);
        assert_eq!(thought.text, "I should check the files.");
        assert!(thought.streaming);
        assert_eq!(thought.timestamp, Some(2.0));
        assert!(timeline.tool_groups()[0].running);

        timeline.apply_event_at(
            &event(
                "tool.start",
                json!({"tool_id": "t1", "name": "terminal", "context": "Inspect"}),
            ),
            Some(3.0),
        );
        assert!(!timeline.entries()[0].streaming);
        assert_eq!(timeline.entries()[0].finished_at, Some(3.0));
        timeline.apply_event_at(
            &event("tool.complete", json!({"tool_id": "t1", "summary": "ok"})),
            Some(4.0),
        );
        timeline.apply_event_at(
            &event("reasoning.delta", json!({"text": "Now I can answer."})),
            Some(5.0),
        );
        timeline.apply_event_at(&event("message.delta", json!({"text": "Done."})), Some(6.0));
        timeline.apply_event_at(
            &event("message.complete", json!({"text": "Done."})),
            Some(7.0),
        );
        let entries = timeline.entries();
        let roles: Vec<EntryRole> = entries.iter().map(|entry| entry.role).collect();
        assert_eq!(
            roles,
            [
                EntryRole::Reasoning,
                EntryRole::Tool,
                EntryRole::Reasoning,
                EntryRole::Assistant,
            ]
        );
        assert_eq!(entries[2].text, "Now I can answer.");
        assert!(!entries[2].streaming);
        assert_eq!(entries[2].finished_at, Some(6.0));
        assert_eq!(entries[3].text, "Done.");
        assert!(!entries[3].streaming);
        assert_eq!(entries[3].finished_at, Some(7.0));

        let groups = timeline.tool_groups();
        assert_eq!(groups.len(), 1, "thoughts join the surrounding work group");
        assert_eq!((groups[0].start, groups[0].end), (0, 3));
        assert_eq!(groups[0].duration_seconds, Some(4.0));
    }

    #[test]
    fn reasoning_available_replaces_the_streamed_thought_once() {
        let mut timeline = Timeline::new();
        timeline.apply_event_at(
            &event("reasoning.delta", json!({"text": "draft thought"})),
            Some(1.0),
        );
        timeline.apply_event_at(
            &event(
                "reasoning.available",
                json!({"text": "Final summary thought."}),
            ),
            Some(2.0),
        );
        assert_eq!(timeline.entries().len(), 1);
        assert_eq!(timeline.entries()[0].text, "Final summary thought.");
        assert!(timeline.entries()[0].streaming);
        timeline.apply_event_at(
            &event("message.delta", json!({"text": "Answer."})),
            Some(3.0),
        );
        let roles: Vec<EntryRole> = timeline.entries().iter().map(|entry| entry.role).collect();
        assert_eq!(roles, [EntryRole::Reasoning, EntryRole::Assistant]);
        assert_eq!(timeline.entries()[0].text, "Final summary thought.");
        assert!(!timeline.entries()[0].streaming);
        assert_eq!(timeline.entries()[0].finished_at, Some(3.0));

        // A late replacement summary after answer text started must not add a second block.
        timeline.apply_event_at(
            &event(
                "reasoning.available",
                json!({"text": "Late duplicate summary."}),
            ),
            Some(3.5),
        );
        let roles: Vec<EntryRole> = timeline.entries().iter().map(|entry| entry.role).collect();
        assert_eq!(roles, [EntryRole::Reasoning, EntryRole::Assistant]);
        assert_eq!(timeline.entries()[1].text, "Answer.");
    }

    #[test]
    fn history_extracts_reasoning_content_details_and_display_projection() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({
                "role": "assistant",
                "text": "",
                "reasoning_content": "From reasoning_content"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant",
                "text": "Structured reply",
                "reasoning_details": "[{\"type\":\"thinking\",\"thinking\":\"Structured thought.\",\"signature\":\"opaque\"}]"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant",
                "text": "Projected reply",
                "reasoning": "raw thought",
                "display_reasoning": "projected thought"
            }))
            .unwrap(),
        ]);
        let entries = timeline.entries();
        let roles: Vec<EntryRole> = entries.iter().map(|entry| entry.role).collect();
        assert_eq!(
            roles,
            [
                EntryRole::Reasoning,
                EntryRole::Reasoning,
                EntryRole::Assistant,
                EntryRole::Reasoning,
                EntryRole::Assistant,
            ]
        );
        assert_eq!(entries[0].text, "From reasoning_content");
        assert_eq!(entries[1].text, "Structured thought.");
        assert_eq!(entries[2].text, "Structured reply");
        assert_eq!(entries[3].text, "projected thought");
        assert_eq!(entries[4].text, "Projected reply");
    }

    #[test]
    fn streaming_deltas_open_one_segment_and_completion_uses_final_text() {
        let mut timeline = Timeline::new();
        timeline.apply_event(&event("message.start", json!({})));
        timeline.apply_event(&event("message.delta", json!({"text":"Hel"})));
        timeline.apply_event(&event("message.delta", json!({"text":"lo"})));
        assert_eq!(timeline.entries().len(), 1);
        assert!(timeline.entries()[0].streaming);
        assert_eq!(timeline.entries()[0].text, "Hello");
        timeline.apply_event(&event("message.complete", json!({"text":"Hello final"})));
        assert!(!timeline.is_streaming());
        assert_eq!(timeline.entries()[0].text, "Hello final");
        assert!(!timeline.entries()[0].streaming);
    }

    #[test]
    fn tool_events_close_the_text_segment_and_update_the_same_tool_row() {
        let mut timeline = Timeline::new();
        timeline.apply_event(&event("message.delta", json!({"text":"Checking."})));
        timeline.apply_event(&event(
            "tool.start",
            json!({"tool_id":"t1","name":"terminal","context":"Run tests","preview":"cargo test"}),
        ));
        assert!(!timeline.is_streaming());
        timeline.apply_event(&event(
            "tool.progress",
            json!({"tool_id":"t1","message":"50%","percent":50}),
        ));
        timeline.apply_event(&event(
            "tool.complete",
            json!({"tool_id":"t1","name":"terminal","summary":"All tests passed"}),
        ));
        timeline.apply_event(&event("message.delta", json!({"text":"Done."})));
        let kinds: Vec<EntryRole> = timeline.entries().iter().map(|e| e.role).collect();
        assert_eq!(
            kinds,
            [EntryRole::Assistant, EntryRole::Tool, EntryRole::Assistant]
        );
        let tool = &timeline.entries()[1];
        assert_eq!(tool.id, "t1");
        assert_eq!(tool.status, EntryStatus::Done);
        assert_eq!(tool.text, "All tests passed");
        assert_eq!(timeline.entries()[2].text, "Done.");
    }

    #[test]
    fn empty_completed_assistant_segment_is_removed() {
        let mut timeline = Timeline::new();
        timeline.apply_event(&event("message.delta", json!({"text":"partial"})));
        timeline.apply_event(&event("message.complete", json!({"text":""})));
        assert_eq!(timeline.entries().len(), 1);
        // `text` absent/empty finalizes using the accumulated deltas rather than deleting them.
        assert_eq!(timeline.entries()[0].text, "partial");
    }

    #[test]
    fn delta_without_text_or_unknown_event_is_ignored() {
        let mut timeline = Timeline::new();
        timeline.apply_event(&event("message.delta", json!({"text":null})));
        timeline.apply_event(&event("session.title", json!({"title":"x"})));
        assert!(timeline.entries().is_empty());
    }

    #[test]
    fn tool_groups_span_consecutive_actions_and_report_live_duration() {
        let mut timeline = Timeline::new();
        timeline.add_user_message("run things", Some(9.0));
        timeline.apply_event_at(
            &event(
                "tool.start",
                json!({"tool_id":"t1","name":"terminal","context":"First"}),
            ),
            Some(10.0),
        );
        timeline.apply_event_at(
            &event("tool.complete", json!({"tool_id":"t1","summary":"done"})),
            Some(12.5),
        );
        timeline.apply_event_at(
            &event(
                "tool.start",
                json!({"tool_id":"t2","name":"terminal","context":"Second"}),
            ),
            Some(13.5),
        );
        timeline.apply_event_at(
            &event("tool.complete", json!({"tool_id":"t2","summary":"done"})),
            Some(15.0),
        );
        timeline.apply_event_at(
            &event("message.complete", json!({"text":"Finished"})),
            Some(16.0),
        );

        let groups = timeline.tool_groups();
        assert_eq!(groups.len(), 1);
        let group = groups[0];
        assert_eq!((group.start, group.end), (1, 3));
        assert_eq!(group.started_at, Some(10.0));
        assert_eq!(group.duration_seconds, Some(5.0));
        assert!(!group.running);

        // Non-tool entries split groups, and a running group has no final duration yet.
        timeline.apply_event_at(
            &event("tool.start", json!({"tool_id":"t3","name":"terminal"})),
            Some(20.0),
        );
        let groups = timeline.tool_groups();
        assert_eq!(groups.len(), 2);
        assert_eq!((groups[1].start, groups[1].end), (4, 5));
        assert!(groups[1].running);
        assert_eq!(groups[1].duration_seconds, None);
        assert_eq!(groups[1].started_at, Some(20.0));
    }

    #[test]
    fn tool_events_keep_args_result_and_error_for_expansion() {
        let mut timeline = Timeline::new();
        timeline.apply_event_at(
            &event(
                "tool.start",
                json!({"tool_id":"t1","tool_name":"terminal","args":{"command":"echo hi"}}),
            ),
            Some(1.0),
        );
        timeline.apply_event_at(
            &event(
                "tool.complete",
                json!({
                    "tool_id":"t1",
                    "tool_name":"terminal",
                    "args":{"command":"echo hi"},
                    "result":{"stdout":"hi\n","exit_code":0},
                    "is_error":false
                }),
            ),
            Some(2.0),
        );
        let entry = &timeline.entries()[0];
        assert_eq!(entry.tool_name.as_deref(), Some("terminal"));
        assert_eq!(
            entry.args.as_ref().and_then(|value| value.get("command")),
            Some(&json!("echo hi"))
        );
        assert_eq!(
            entry.result.as_ref().and_then(|value| value.get("stdout")),
            Some(&json!("hi\n"))
        );
        assert_eq!(entry.status, EntryStatus::Done);
        assert_eq!(entry.error, None);

        let mut history = Timeline::new();
        history.load_history(&[serde_json::from_value(json!({
            "role":"tool",
            "tool_name":"vision_analyze",
            "args":{"image_url":"/tmp/a.png"},
            "content":{"success":true,"analysis":"ok"},
            "timestamp":1.0
        }))
        .unwrap()]);
        let entry = &history.entries()[0];
        assert_eq!(entry.tool_name.as_deref(), Some("vision_analyze"));
        assert_eq!(
            entry.args.as_ref().and_then(|value| value.get("image_url")),
            Some(&json!("/tmp/a.png"))
        );
        assert_eq!(
            entry
                .result
                .as_ref()
                .and_then(|value| value.get("analysis")),
            Some(&json!("ok"))
        );
    }

    #[test]
    fn rest_tool_results_hydrate_compact_history_entries() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[serde_json::from_value(json!({
            "role": "tool",
            "name": "vision_analyze",
            "tool_call_id": "call_v1",
            "args": {"image_url": "/tmp/photo.png", "question": "What is it?"},
            "timestamp": 10.0
        }))
        .unwrap()]);
        assert!(timeline.entries()[0].result.is_none());

        let changed = timeline.apply_tool_results(&[
            serde_json::from_value(json!({
                "id": 42,
                "role": "tool",
                "tool_name": "vision_analyze",
                "tool_call_id": "call_v1",
                "content": "{\"success\": true, \"analysis\": \"A rocket lifting off.\"}",
                "timestamp": 10.0
            }))
            .unwrap(),
            // A live result already present must not be overwritten by an older stored row.
            serde_json::from_value(json!({
                "id": 43,
                "role": "tool",
                "tool_call_id": "call_other",
                "content": "ignored"
            }))
            .unwrap(),
        ]);
        assert!(changed);
        let entry = &timeline.entries()[0];
        assert_eq!(entry.tool_name.as_deref(), Some("vision_analyze"));
        assert!(matches!(entry.result.as_ref(), Some(Value::String(_))));
        assert_eq!(entry.row_id, Some(42));

        let mut live = Timeline::new();
        live.apply_event_at(
            &event(
                "tool.complete",
                json!({
                    "tool_id": "call_live",
                    "name": "vision_analyze",
                    "result": {"success": true, "analysis": "fresh"}
                }),
            ),
            Some(20.0),
        );
        assert!(
            !live.apply_tool_results(&[serde_json::from_value(json!({
                "id": 99,
                "role": "tool",
                "tool_call_id": "call_live",
                "content": "{\"success\": true, \"analysis\": \"stale\"}"
            }))
            .unwrap()])
        );
        let result = live.entries()[0].result.as_ref().unwrap();
        assert_eq!(
            result.get("analysis").and_then(Value::as_str),
            Some("fresh")
        );

        let mut unchanged = Timeline::new();
        unchanged.load_history(&[serde_json::from_value(json!({
            "role": "tool",
            "name": "read_file",
            "tool_call_id": "call_1"
        }))
        .unwrap()]);
        assert!(
            !unchanged.apply_tool_results(&[serde_json::from_value(json!({
                "id": 7,
                "role": "tool",
                "tool_call_id": "call_missing",
                "content": "body"
            }))
            .unwrap()])
        );
    }

    #[test]
    fn history_tool_groups_use_available_row_timestamps() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({"role":"tool","name":"a","timestamp":100.0})).unwrap(),
            serde_json::from_value(json!({"role":"tool","name":"b","timestamp":112.0})).unwrap(),
            serde_json::from_value(json!({"role":"assistant","text":"Done","timestamp":113.0}))
                .unwrap(),
        ]);
        let groups = timeline.tool_groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].duration_seconds, Some(12.0));

        // A single history tool row can end at the following assistant row's timestamp, even when
        // that row projects its reasoning before the reply.
        let mut single = Timeline::new();
        single.load_history(&[
            serde_json::from_value(json!({"role":"tool","name":"a","timestamp":100.0})).unwrap(),
            serde_json::from_value(
                json!({"role":"assistant","text":"Done","reasoning":"thought","timestamp":104.0}),
            )
            .unwrap(),
        ]);
        assert_eq!(single.tool_groups()[0].duration_seconds, Some(4.0));
    }

    #[test]
    fn history_rehydrates_persisted_user_image_hints_and_screenshot_markers() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({
                "role": "user",
                "text": "What is on screen?\n\n[Image attached at: /tmp/shot.png]\n[screenshot]",
                "row_id": 1
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "text": "[Image attached at: /tmp/only.png]\n[screenshot]",
                "row_id": 2
            }))
            .unwrap(),
        ]);
        let entries = timeline.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "What is on screen?");
        assert_eq!(entries[0].attachments, ["shot.png"]);
        assert_eq!(entries[0].attachment_previews, ["/tmp/shot.png"]);
        assert_eq!(entries[1].text, "");
        assert_eq!(entries[1].attachments, ["only.png"]);
        assert_eq!(entries[1].attachment_previews, ["/tmp/only.png"]);
    }

    #[test]
    fn history_rehydrates_projected_image_refs_and_drops_screenshot_placeholders() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({
                "role": "user",
                "text": "@image:`/tmp/my shot.png`\nlook at this\n[screenshot]",
                "row_id": 3
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "text": "Explain [Image attached at: /not/an/attachment.png] in this sentence.",
                "row_id": 4
            }))
            .unwrap(),
        ]);
        let entries = timeline.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "look at this");
        assert_eq!(entries[0].attachments, ["my shot.png"]);
        assert_eq!(entries[0].attachment_previews, ["/tmp/my shot.png"]);
        assert_eq!(
            entries[1].text,
            "Explain [Image attached at: /not/an/attachment.png] in this sentence."
        );
        assert!(entries[1].attachments.is_empty());
    }

    #[test]
    fn merging_peer_prompts_inserts_before_the_live_reply_without_duplicates() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({"role":"user","text":"Earlier","row_id":1})).unwrap(),
            serde_json::from_value(json!({"role":"assistant","text":"Reply","row_id":2})).unwrap(),
        ]);
        timeline.apply_event(&event("message.start", json!({})));
        timeline.apply_event(&event("message.delta", json!({"text": "Partial reply"})));
        let snapshot: Vec<TranscriptMessage> = vec![
            serde_json::from_value(json!({"role":"user","text":"Earlier","row_id":1})).unwrap(),
            serde_json::from_value(
                json!({"role":"user","text":"Sent from another client","row_id":3}),
            )
            .unwrap(),
        ];
        assert!(timeline.merge_user_messages(&snapshot, Some(2)));
        let entries = timeline.entries();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].text, "Earlier");
        assert_eq!(entries[1].text, "Reply");
        assert_eq!(entries[2].text, "Sent from another client");
        assert_eq!(entries[2].row_id, Some(3));
        assert_eq!(entries[3].text, "Partial reply");
        assert!(entries[3].streaming);
        assert!(!timeline.merge_user_messages(&snapshot, Some(2)));
        timeline.apply_event(&event("message.delta", json!({"text": " continues"})));
        assert_eq!(timeline.entries()[3].text, "Partial reply continues");
    }

    #[test]
    fn optimistic_user_message_can_be_marked_failed_or_removed() {
        let mut timeline = Timeline::new();
        let id = timeline.add_user_message("  question  ", Some(5.0));
        assert_eq!(timeline.entries().len(), 1);
        timeline.mark_entry_failed(&id);
        assert_eq!(timeline.entries()[0].status, EntryStatus::Failed);
        timeline.remove_entry(&id);
        assert!(timeline.entries().is_empty());
    }

    #[test]
    fn history_process_completion_is_a_notice_not_a_user_prompt() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({"role":"user","text":"Run the tests","row_id":1}))
                .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "content": "[IMPORTANT: Background process proc_1 completed normally (exit code 0).\nCommand: cargo test\nOutput:\nall green]\n\n[INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user. Do not treat it as user input, and do not reply to any earlier chat message because of it.]",
                "display_kind": "process_complete",
                "display_metadata": {"display_text": "Background Process Finished: cargo test"},
                "row_id": 2
            }))
            .unwrap(),
            serde_json::from_value(json!({"role":"assistant","text":"Tests passed."})).unwrap(),
        ]);
        let entries = timeline.entries();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].role, EntryRole::User);
        assert_eq!(entries[1].role, EntryRole::Process);
        assert_eq!(
            entries[1].title.as_deref(),
            Some("Background Process Finished: cargo test")
        );
        assert_eq!(entries[1].text, "Command: cargo test\nOutput:\nall green");
        assert!(!entries[1].text.contains("INTERNAL NOTIFICATION"));
        assert_eq!(entries[1].row_id, Some(2));
        assert_eq!(entries[2].role, EntryRole::Assistant);
    }

    #[test]
    fn history_normalises_machine_notices_and_metadata() {
        use crate::model::TranscriptMessage;
        let mut timeline = Timeline::new();
        let messages = vec![
            TranscriptMessage {
                role: "user".to_owned(),
                content: Some(Value::String("clean my prompt".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                content: Some(Value::String("[System: model switch]".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                content: Some(Value::String("model-only copy".to_owned())),
                display_metadata: Some(serde_json::json!({"model_only": true})),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                display_kind: Some("model_switch".to_owned()),
                content: Some(Value::String("model changed".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                display_kind: Some("auto_continue".to_owned()),
                content: Some(Value::String("[System note: Your previous turn was interrupted mid-run...]".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                display_kind: Some("personality_switch".to_owned()),
                content: Some(Value::String("personality changed".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                display_kind: Some("content_refused".to_owned()),
                content: Some(Value::String("refused prompt".to_owned())),
                display_metadata: Some(serde_json::json!({"content_refused": {"notice": "Refused by safety filter."}})),
                ..Default::default()
            },
            TranscriptMessage {
                role: "system".to_owned(),
                display_kind: Some("plugin_card".to_owned()),
                content: Some(Value::String("[plugin posted a card abc]".to_owned())),
                display_metadata: Some(serde_json::json!({
                    "display_text": "Plugin card body",
                    "plugin_card": {
                        "plugin_id": "demo/plugin",
                        "card_id": "abc",
                        "directive": {"name": "demo-card", "attrs": {"title": "Hi"}}
                    }
                })),
                ..Default::default()
            },
            TranscriptMessage {
                role: "user".to_owned(),
                content: Some(Value::String("Message from 🤖 researcher (@res): please check".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "system".to_owned(),
                content: Some(Value::String("slash:/usage\nTokens\n[||||      ]".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "system".to_owned(),
                content: Some(Value::String("steer:use tests".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "system".to_owned(),
                content: Some(Value::String("review:memory: saved preference".to_owned())),
                ..Default::default()
            },
            TranscriptMessage {
                role: "assistant".to_owned(),
                content: Some(Value::String("partial answer".to_owned())),
                display_metadata: Some(serde_json::json!({"interrupted": true, "reactions": [{"emoji": "👍"}]})),
                ..Default::default()
            },
            TranscriptMessage {
                role: "assistant".to_owned(),
                display_kind: Some("failed_turn".to_owned()),
                content: Some(Value::String("Your request was not processed. Send it again if you still want me to carry it out.".to_owned())),
                display_metadata: Some(serde_json::json!({"error": "upstream timeout", "error_surface": {"code": "timeout", "message": "Timed out"}})),
                ..Default::default()
            },
        ];
        timeline.load_history(&messages);
        let entries = timeline.entries();
        assert_eq!(entries[0].role, EntryRole::User);
        assert_eq!(entries[0].text, "clean my prompt");
        assert_eq!(entries[1].notice, Some(EntryNotice::ModelSwitch));
        assert_eq!(entries[2].notice, Some(EntryNotice::AutoContinue));
        assert_eq!(entries[3].notice, Some(EntryNotice::PersonalitySwitch));
        assert_eq!(entries[4].notice, Some(EntryNotice::ContentRefused));
        assert_eq!(entries[4].text, "refused prompt");
        assert_eq!(
            entries[4].detail.as_deref(),
            Some("Refused by safety filter.")
        );
        assert_eq!(entries[5].notice, Some(EntryNotice::PluginCard));
        assert_eq!(entries[5].text, "Plugin card body");
        assert_eq!(entries[5].title.as_deref(), Some("demo-card"));
        assert_eq!(entries[6].notice, Some(EntryNotice::AgentMessage));
        assert_eq!(entries[6].title.as_deref(), Some("researcher"));
        assert_eq!(entries[6].text, "please check");
        assert_eq!(entries[7].notice, Some(EntryNotice::SlashStatus));
        assert_eq!(entries[7].title.as_deref(), Some("/usage"));
        assert_eq!(entries[8].notice, Some(EntryNotice::Steer));
        assert_eq!(entries[9].notice, Some(EntryNotice::ReviewNote));
        assert_eq!(entries[9].title.as_deref(), Some("memory"));
        let partial = entries
            .iter()
            .find(|entry| entry.text == "partial answer")
            .unwrap();
        assert!(partial.interrupted);
        assert_eq!(partial.reactions, ["👍"]);
        let failed = entries.last().unwrap();
        assert_eq!(failed.notice, Some(EntryNotice::FailedTurn));
        assert_eq!(failed.error.as_deref(), Some("upstream timeout"));
        assert_eq!(failed.retry_prompt.as_deref(), Some("clean my prompt"));
    }

    #[test]
    fn history_strips_generated_image_echoes() {
        use crate::model::TranscriptMessage;
        let mut timeline = Timeline::new();
        let messages = vec![
            TranscriptMessage {
                role: "tool".to_owned(),
                name: Some("image_generate".to_owned()),
                content: Some(
                    serde_json::json!({"success": true, "host_image": "/tmp/gen/cat.png"}),
                ),
                ..Default::default()
            },
            TranscriptMessage {
                role: "assistant".to_owned(),
                content: Some(Value::String(
                    "Done!\n\n![cat](/tmp/gen/cat.png)\n\nMEDIA:/tmp/gen/cat.png".to_owned(),
                )),
                ..Default::default()
            },
        ];
        timeline.load_history(&messages);
        let assistant = timeline
            .entries()
            .iter()
            .find(|entry| entry.role == EntryRole::Assistant)
            .unwrap();
        assert!(!assistant.text.contains("cat.png"), "{}", assistant.text);
        assert!(assistant.text.contains("Done!"));
    }

    #[test]
    fn history_hides_hidden_rows_and_keeps_legacy_process_notices() {
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            serde_json::from_value(json!({
                "role": "user",
                "content": "Continue where you left off.",
                "display_kind": "hidden"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "content": "[IMPORTANT: Background process proc_2 failed (exit code 1).\nOutput:\nboom]",
                "display_metadata": "{\"display_text\":\"Background Process Failed (exit 1): verify\"}"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "content": "I saw [IMPORTANT: something] in a log"
            }))
            .unwrap(),
        ]);
        let entries = timeline.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].role, EntryRole::Process);
        assert_eq!(
            entries[0].title.as_deref(),
            Some("Background Process Failed (exit 1): verify")
        );
        assert_eq!(entries[0].text, "Output:\nboom");
        assert_eq!(entries[1].role, EntryRole::User);
    }

    #[test]
    fn live_process_wake_shows_the_notice_before_the_reply() {
        let mut timeline = Timeline::new();
        let start = event(
            "message.start",
            json!({
                "turn_id": "turn-1",
                "display_kind": "process_complete",
                "display_text": "Background Process Finished: make",
                "text": "[IMPORTANT: Background process p finished (exit code 0).\nCommand: make\nOutput:\nok]"
            }),
        );
        timeline.apply_event_at(&start, Some(1.0));
        // A replayed start of the same turn does not add a second notice.
        timeline.apply_event_at(&start, Some(1.5));
        timeline.apply_event_at(
            &event("message.delta", json!({"text": "It finished."})),
            Some(2.0),
        );
        timeline.apply_event_at(
            &event("message.complete", json!({"text": "It finished."})),
            Some(3.0),
        );
        let entries = timeline.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].role, EntryRole::Process);
        assert_eq!(
            entries[0].title.as_deref(),
            Some("Background Process Finished: make")
        );
        assert_eq!(entries[0].text, "Command: make\nOutput:\nok");
        assert_eq!(entries[1].role, EntryRole::Assistant);
        assert_eq!(entries[1].text, "It finished.");
    }

    #[test]
    fn history_projects_compaction_handoffs_like_the_original_client() {
        use crate::markers::COMPACTION_END_MARKER;
        let summary = format!(
            "[CONTEXT COMPACTION — REFERENCE ONLY] Earlier turns were compacted into the summary below.\n\n## Historical Task Snapshot\nold work\n\n{COMPACTION_END_MARKER}"
        );
        let mut timeline = Timeline::new();
        timeline.load_history(&[
            // Pure standalone handoff: model-facing scaffolding only, never painted.
            serde_json::from_value(json!({"role": "user", "content": summary, "row_id": 1}))
                .unwrap(),
            // Handoff with the live ask preserved after the end marker: paint only the ask.
            serde_json::from_value(json!({
                "role": "user",
                "content": format!("{summary}\n\nREAL ASK"),
                "row_id": 2
            }))
            .unwrap(),
            // Merged carrier: preserved prior tail before the summary marker.
            serde_json::from_value(json!({
                "role": "user",
                "content": "prior tail question\n\n[END OF PRIOR CONTEXT — COMPACTION SUMMARY BELOW]\n[CONTEXT COMPACTION — REFERENCE ONLY] summary",
                "row_id": 3
            }))
            .unwrap(),
            // Same merged form when the compressor wrapped the prior tail in its header.
            serde_json::from_value(json!({
                "role": "user",
                "content": "[PRIOR CONTEXT — for reference only; not a new message]\nprior tail after header\n\n[END OF PRIOR CONTEXT — COMPACTION SUMMARY BELOW]\n[CONTEXT SUMMARY]: summary",
                "row_id": 4
            }))
            .unwrap(),
            // A legacy hidden flag on a merged carrier must not hide its preserved live ask.
            serde_json::from_value(json!({
                "role": "user",
                "content": format!("{summary}\n\nhidden carrier ask"),
                "display_kind": "hidden",
                "row_id": 5
            }))
            .unwrap(),
            // A summary prepended to an assistant tail keeps the real reply.
            serde_json::from_value(json!({
                "role": "assistant",
                "content": format!("{summary}\n\nActual answer."),
                "row_id": 6
            }))
            .unwrap(),
            // Legacy summary prefix and the compressor continuation marker are scaffolding too.
            serde_json::from_value(json!({
                "role": "user",
                "content": "[CONTEXT SUMMARY]: old compacted history",
                "row_id": 7
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user",
                "content": "Continue from the compressed conversation context above. This marker exists because no human user turn was available.",
                "row_id": 8
            }))
            .unwrap(),
            // A metadata-flagged summary is hidden even when the prefix is absent.
            serde_json::from_value(json!({
                "role": "user",
                "content": "plain summary body",
                "_compressed_summary": true,
                "row_id": 9
            }))
            .unwrap(),
            // A normal prompt quoting the marker is not a handoff.
            serde_json::from_value(json!({
                "role": "user",
                "content": "Please explain [CONTEXT COMPACTION — REFERENCE ONLY] in the docs",
                "row_id": 10
            }))
            .unwrap(),
        ]);
        let entries = timeline.entries();
        assert_eq!(entries.len(), 6, "{entries:#?}");
        assert_eq!(entries[0].role, EntryRole::User);
        assert_eq!(entries[0].text, "REAL ASK");
        assert_eq!(entries[0].row_id, Some(2));
        assert_eq!(entries[1].text, "prior tail question");
        assert_eq!(entries[1].row_id, Some(3));
        assert_eq!(entries[2].text, "prior tail after header");
        assert_eq!(entries[2].row_id, Some(4));
        assert_eq!(entries[3].text, "hidden carrier ask");
        assert_eq!(entries[3].row_id, Some(5));
        assert_eq!(entries[4].role, EntryRole::Assistant);
        assert_eq!(entries[4].text, "Actual answer.");
        assert_eq!(entries[4].row_id, Some(6));
        assert_eq!(
            entries[5].text,
            "Please explain [CONTEXT COMPACTION — REFERENCE ONLY] in the docs"
        );
        assert!(
            entries
                .iter()
                .all(|entry| !entry.text.contains("Earlier turns were compacted"))
        );
    }

    #[test]
    fn merging_peer_prompts_skips_compaction_handoffs_and_merges_unwrapped_asks() {
        let summary = "[CONTEXT COMPACTION — REFERENCE ONLY] Earlier turns were compacted.\n\n--- END OF CONTEXT SUMMARY — respond to the message below, not the summary above ---";
        let mut timeline = Timeline::new();
        timeline.load_history(&[serde_json::from_value(
            json!({"role": "user", "content": "existing ask", "row_id": 1}),
        )
        .unwrap()]);
        let merged = timeline.merge_user_messages(
            &[
                serde_json::from_value(json!({"role": "user", "content": summary, "row_id": 2}))
                    .unwrap(),
                serde_json::from_value(json!({
                    "role": "user",
                    "content": format!("{summary}\n\nexisting ask"),
                    "row_id": 1
                }))
                .unwrap(),
                serde_json::from_value(json!({
                    "role": "user",
                    "content": format!("{summary}\n\nnew peer ask"),
                    "row_id": 3
                }))
                .unwrap(),
            ],
            None,
        );
        assert!(merged);
        let texts: Vec<&str> = timeline
            .entries()
            .iter()
            .filter(|entry| entry.role == EntryRole::User)
            .map(|entry| entry.text.as_str())
            .collect();
        assert_eq!(texts, ["existing ask", "new peer ask"]);
        assert!(
            timeline
                .entries()
                .iter()
                .all(|entry| !entry.text.contains("CONTEXT COMPACTION"))
        );
    }
}
