//! Param builders for the gateway's canonical session-authority contract.
//!
//! The live gateway rejects unknown or missing keys with `4001 invalid_params` before dispatch
//! (`tui_gateway/contracts/canonical.py`). Keeping the exact shapes here — and testing them — stops
//! legacy-looking extras such as `lazy`, `inline_images` or `source: "desktop"` from silently
//! breaking create/resume/submit/interrupt on a canonical owner.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A process-unique request/submission id (not a security token). Uses time + pid + counter so no
/// extra random-number dependency is needed for opaque idempotency keys.
pub fn fresh_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let counter = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{prefix}-{:x}-{:x}-{:x}",
        nanos,
        std::process::id(),
        counter
    )
}

/// `session.create` on the canonical owner: `source` is the closed enum `cli|tui|gui|acp|tool|oneshot`
/// (use `gui` for desktop clients) and an opaque `request_id` makes a retry idempotent.
pub fn create_session_params(request_id: &str) -> Value {
    json!({
        "source": "gui",
        "request_id": request_id,
    })
}

/// `session.create` with a per-chat model selection. Canonical create accepts `model` and
/// `provider` alongside the usual source/request id.
pub fn create_session_params_with_model(request_id: &str, provider: &str, model: &str) -> Value {
    create_session_params_with_selection(request_id, Some((provider, model)), None, None)
}

/// `session.create` with a per-chat model/provider pick and optional reasoning/fast settings.
/// Canonical create names the effort `reasoning` (not `reasoning_effort`) and the speed tier
/// `service_tier` (`priority` for Fast on, `normal` for Fast off).
pub fn create_session_params_with_selection(
    request_id: &str,
    model: Option<(&str, &str)>,
    reasoning_effort: Option<&str>,
    service_tier: Option<&str>,
) -> Value {
    let mut params = create_session_params(request_id);
    if let Some((provider, model)) = model {
        let provider = provider.trim();
        let model = model.trim();
        if !provider.is_empty() && !model.is_empty() {
            params["provider"] = json!(provider);
            params["model"] = json!(model);
        }
    }
    if let Some(effort) = reasoning_effort
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        params["reasoning"] = json!(effort);
    }
    if let Some(tier) = service_tier
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        params["service_tier"] = json!(tier);
    }
    params
}

/// `model.options` for the picker: only explicitly configured providers. With `session_id` the
/// result is layered over that session's live model/provider; without it, over the profile default.
/// `refresh` asks the gateway to bust its provider-model cache and re-pull live inventories.
pub fn model_options_params(session_id: Option<&str>, refresh: bool) -> Value {
    let mut params = json!({"explicit_only": true});
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        params["session_id"] = json!(session_id);
    }
    if refresh {
        params["refresh"] = json!(true);
    }
    params
}

/// `session.mutate` switching the model of a live session. The canonical owner fences value
/// mutations on the session's current revision and execution generation.
pub fn model_mutate_params(
    runtime_session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    provider: &str,
    model: &str,
    request_id: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "expected_generation": expected_generation,
        "operation": "model",
        "payload": {
            "provider": provider,
            "model": model,
        },
    })
}

/// `session.mutate` taking back a user turn and everything after it (`target_message_id` is the
/// durable user row id from history / a submit receipt).
pub fn rewind_mutate_params(
    runtime_session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    target_message_id: i64,
    request_id: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "expected_generation": expected_generation,
        "operation": "rewind",
        "payload": {
            "target_message_id": target_message_id,
        },
    })
}

/// `session.steer` / `session.redirect`: inject guidance into the running turn.
pub fn steer_params(runtime_session_id: &str, text: &str) -> Value {
    json!({
        "session_id": runtime_session_id,
        "text": text,
    })
}

/// Upload one pasted/selected image into the session's next-turn queue.
pub fn image_attach_bytes_params(
    runtime_session_id: &str,
    content_base64: &str,
    filename: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "content_base64": content_base64,
        "filename": filename,
    })
}

/// Stage a non-image file by value and return the `@file:` reference to prepend to the prompt.
pub fn file_attach_data_url_params(runtime_session_id: &str, name: &str, data_url: &str) -> Value {
    json!({
        "session_id": runtime_session_id,
        "name": name,
        "data_url": data_url,
    })
}

/// Add the active profile to a profile-scoped request. Canonical methods accept `profile` on the
/// envelope (and `session.create` includes it in its own allow-list).
pub fn scoped_params(mut params: Value, profile: &str) -> Value {
    if let Some(object) = params.as_object_mut() {
        let profile = profile.trim();
        if !profile.is_empty() {
            object.insert("profile".to_owned(), json!(profile));
        }
    }
    params
}

pub fn profiles_list_params(include_sessions: bool) -> Value {
    json!({"include_sessions": include_sessions})
}

/// `profiles.configure` appearance/name write: sends the merged `hermes-bots` object under
/// `ui_meta`, fenced by its per-key CAS revision when the roster supplied one.
pub fn profile_bot_meta_params(
    name: &str,
    bot_meta: Value,
    expected_revision: Option<i64>,
) -> Value {
    let mut params = json!({
        "name": name,
        "ui_meta": {"hermes-bots": bot_meta},
    });
    if let Some(revision) = expected_revision {
        params["ui_meta_expected_revisions"] = json!({"hermes-bots": revision});
    }
    params
}

/// `profiles.create` (new profile or duplicate of `clone_from`). Optional soul/persona is written
/// by the owner when accepted; older owners may ignore it.
pub fn profile_create_params(name: &str, clone_from: Option<&str>, soul: Option<&str>) -> Value {
    let mut params = json!({"name": name});
    if let Some(source) = clone_from
        .map(str::trim)
        .filter(|source| !source.is_empty())
    {
        params["clone_from"] = json!(source);
    }
    if let Some(soul) = soul.filter(|soul| !soul.trim().is_empty()) {
        params["soul"] = json!(soul);
    }
    params
}

/// `profiles.configure` updating only the profile's SOUL.md instructions.
pub fn profile_soul_params(name: &str, soul: &str) -> Value {
    json!({"name": name, "soul": soul})
}

/// `profiles.configure` pinning the profile's default model/provider. A guarded model answers
/// `confirm_required` + `confirm_message` and writes nothing until resent with
/// `confirm_expensive_model: true`.
pub fn profile_model_params(name: &str, provider: &str, model: &str, confirmed: bool) -> Value {
    let mut params = json!({
        "name": name,
        "provider": provider,
        "model": model,
    });
    if confirmed {
        params["confirm_expensive_model"] = json!(true);
    }
    params
}

/// `profiles.configure` updating only the profile's description metadata.
pub fn profile_description_params(name: &str, description: &str) -> Value {
    json!({"name": name, "description": description})
}

/// `profiles.configure` replacing the profile's disabled skills list.
pub fn profile_skills_params(name: &str, disabled_skills: &[String]) -> Value {
    json!({"name": name, "disabled_skills": disabled_skills})
}

/// `profiles.configure` replacing the profile's enabled toolsets pin. An empty list clears the
/// pin so the platform default applies again.
pub fn profile_toolsets_params(name: &str, enabled_toolsets: &[String]) -> Value {
    json!({"name": name, "enabled_toolsets": enabled_toolsets})
}

/// `profiles.configure` replacing the profile's enabled MCP server names.
pub fn profile_mcp_servers_params(name: &str, enabled_mcp_servers: &[String]) -> Value {
    json!({"name": name, "enabled_mcp_servers": enabled_mcp_servers})
}

pub fn profile_describe_params(name: &str) -> Value {
    json!({"name": name})
}

pub fn profile_get_asset_params(name: &str, asset: &str) -> Value {
    json!({"name": name, "asset": asset})
}

pub fn profile_set_asset_params(name: &str, asset: &str, data: &str) -> Value {
    json!({"name": name, "asset": asset, "data": data})
}

pub fn profile_clear_asset_params(name: &str, asset: &str) -> Value {
    json!({"name": name, "asset": asset, "clear": true})
}

/// `session.events.since` replay request after reconnect (profile scope is added by the client).
pub fn events_since_params(
    runtime_session_id: &str,
    last_seen: Option<i64>,
    replay_epoch: Option<&str>,
) -> Value {
    let mut params = json!({"session_id": runtime_session_id});
    if let Some(last_seen) = last_seen {
        params["last_seen"] = json!(last_seen);
    }
    if let Some(epoch) = replay_epoch
        .map(str::trim)
        .filter(|epoch| !epoch.is_empty())
    {
        params["replay_epoch"] = json!(epoch);
    }
    params
}

pub fn session_list_params(limit: usize) -> Value {
    json!({"limit": limit})
}

pub fn rename_mutate_params(
    session_id: &str,
    expected_revision: i64,
    title: &str,
    request_id: &str,
) -> Value {
    json!({
        "session_id": session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "operation": "rename",
        "payload": {"title": title},
    })
}

pub fn archive_mutate_params(
    session_id: &str,
    expected_revision: i64,
    archived: bool,
    request_id: &str,
) -> Value {
    json!({
        "session_id": session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "operation": "archive",
        "payload": {"archived": archived},
    })
}

pub fn branch_mutate_params(
    session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    title: Option<&str>,
    request_id: &str,
) -> Value {
    branch_mutate_params_with_through(
        session_id,
        expected_revision,
        expected_generation,
        title,
        None,
        request_id,
    )
}

/// `session.mutate {operation:"branch"}` copying the active transcript through a durable
/// `through_message_id` (a message-level "Branch from here") and/or with an optional title.
pub fn branch_mutate_params_with_through(
    session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    title: Option<&str>,
    through_message_id: Option<i64>,
    request_id: &str,
) -> Value {
    let mut payload = json!({});
    if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
        payload["title"] = json!(title);
    }
    if let Some(through) = through_message_id.filter(|id| *id > 0) {
        payload["through_message_id"] = json!(through);
    }
    json!({
        "session_id": session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "expected_generation": expected_generation,
        "operation": "branch",
        "payload": payload,
    })
}

pub fn compress_mutate_params(
    session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    focus: Option<&str>,
    request_id: &str,
) -> Value {
    let mut payload = json!({});
    if let Some(focus) = focus.map(str::trim).filter(|focus| !focus.is_empty()) {
        payload["focus"] = json!(focus);
    }
    json!({
        "session_id": session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "expected_generation": expected_generation,
        "operation": "compress",
        "payload": payload,
    })
}

/// Revision/generation-fenced canonical deletion through `session.mutate {operation:"delete"}`.
/// `payload` accepts only an optional `keep_pinned` flag; empty means delete normally.
pub fn delete_mutate_params(
    session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    request_id: &str,
) -> Value {
    json!({
        "session_id": session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "expected_generation": expected_generation,
        "operation": "delete",
        "payload": {},
    })
}

/// Legacy direct-delete shape retained only for a backend without `session.mutate` delete.
pub fn session_delete_params(session_id: &str) -> Value {
    json!({"session_id": session_id})
}

/// Guarded model switch retry carrying the owner's one-time confirmation token.
pub fn model_mutate_confirm_params(
    runtime_session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    provider: &str,
    model: &str,
    confirm: &str,
    request_id: &str,
) -> Value {
    let mut params = model_mutate_params(
        runtime_session_id,
        expected_revision,
        expected_generation,
        provider,
        model,
        request_id,
    );
    params["payload"]["confirm"] = json!(confirm);
    params
}

/// `session.mutate` switching the reasoning effort of a live session. The canonical owner fences
/// policy edits on the session's current revision and execution generation.
pub fn reasoning_mutate_params(
    runtime_session_id: &str,
    expected_revision: i64,
    expected_generation: i64,
    effort: &str,
    request_id: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "request_id": request_id,
        "expected_revision": expected_revision,
        "expected_generation": expected_generation,
        "operation": "reasoning",
        "payload": {
            "effort": effort,
        },
    })
}

/// Session-scoped Fast toggle. The canonical owner serves `config.set` with key `fast`; `fast`
/// enables priority speed while `normal` pins standard speed for this session only.
pub fn fast_config_set_params(runtime_session_id: &str, fast: bool) -> Value {
    json!({
        "session_id": runtime_session_id,
        "key": "fast",
        "value": if fast { "fast" } else { "normal" },
    })
}

/// Session-scoped live reasoning visibility (`/reasoning show|hide`). The canonical owner keeps
/// this on the live session only — it is never a settings write. ACP adapters request it the same
/// way so a `gui` viewer receives `reasoning.delta` frames while the model thinks.
pub fn show_reasoning_config_set_params(runtime_session_id: &str, show: bool) -> Value {
    json!({
        "session_id": runtime_session_id,
        "key": "show_reasoning",
        "value": if show { "1" } else { "0" },
    })
}

/// `session.resume` on the canonical owner. `lazy`, `eager_build`, `inline_images` and
/// `close_on_disconnect` are legacy-only keys and must not be sent here.
pub fn resume_session_params(stored_session_id: &str) -> Value {
    json!({
        "session_id": stored_session_id,
        "source": "gui",
        "defer_history": true,
        "omit_messages": true,
    })
}

/// `session.resume` used when reattaching after a dropped socket: take the full canonical
/// snapshot (display transcript, running flag, generation and pending prompts) instead of the
/// send-path's history-omitted resume.
pub fn reattach_session_params(stored_session_id: &str) -> Value {
    json!({
        "session_id": stored_session_id,
        "source": "gui",
        "defer_history": false,
        "omit_messages": false,
    })
}

/// `prompt.submit` on the canonical owner. `submission_id` is required for identified input
/// (the adapter otherwise invents one); `source` is not a submit parameter.
pub fn submit_prompt_params(runtime_session_id: &str, text: &str, submission_id: &str) -> Value {
    json!({
        "session_id": runtime_session_id,
        "text": text,
        "submission_id": submission_id,
    })
}

/// `prompt.submit` with canonical explicit image attachments (`[{path, mime}]`). The desktop
/// identity opts into explicit attachments, so images staged with `image.attach_bytes` are not
/// auto-attached to a text-only submit: each one must be named here.
pub fn submit_prompt_params_with_attachments(
    runtime_session_id: &str,
    text: &str,
    submission_id: &str,
    attachments: &[(String, String)],
) -> Value {
    let mut params = submit_prompt_params(runtime_session_id, text, submission_id);
    if !attachments.is_empty() {
        let items: Vec<Value> = attachments
            .iter()
            .map(|(path, mime)| json!({"path": path, "mime": mime}))
            .collect();
        params["attachments"] = Value::Array(items);
    }
    params
}

/// `session.interrupt` on the canonical owner is generation-fenced: `execution_generation` is
/// required. It is omitted only for legacy gateways that do not advertise the field.
pub fn interrupt_params(runtime_session_id: &str, execution_generation: Option<i64>) -> Value {
    let mut params = json!({"session_id": runtime_session_id});
    if let Some(generation) = execution_generation {
        params["execution_generation"] = json!(generation);
    }
    params
}

/// `prompt.receipt`: current receipt/status of one admission the caller submitted or controls.
/// `include_result` is omitted when `None` (the canonical optional field).
pub fn prompt_receipt_params(
    runtime_session_id: &str,
    admission_id: &str,
    include_result: Option<bool>,
) -> Value {
    let mut params = json!({
        "session_id": runtime_session_id,
        "admission_id": admission_id,
    });
    if let Some(include_result) = include_result {
        params["include_result"] = json!(include_result);
    }
    params
}

/// `prompt.cancel`: retire a queued admission (a started one is interrupted in the same call).
pub fn prompt_cancel_params(runtime_session_id: &str, admission_id: &str) -> Value {
    json!({
        "session_id": runtime_session_id,
        "admission_id": admission_id,
    })
}

/// `prompt.replace_queued`: cancel a still-queued admission and admit the edited prompt as a new
/// admission at the back of the FIFO, in one write bound to the replaced admission. `submission_id`
/// is the edit's stable idempotency identity across retries.
pub fn prompt_replace_queued_params(
    runtime_session_id: &str,
    admission_id: &str,
    submission_id: &str,
    text: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "admission_id": admission_id,
        "submission_id": submission_id,
        "text": text,
    })
}

/// `prompt.resume_queue`: release queued input a Stop held (`session.interrupt hold_queue`).
pub fn prompt_resume_queue_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

/// `prompt.resolve_unknown`: acknowledge a turn lost across an owner restart; the FIFO behind it
/// resumes. Fenced by the unknown admission's execution generation; never requeues its input.
pub fn prompt_resolve_unknown_params(
    runtime_session_id: &str,
    admission_id: &str,
    execution_generation: i64,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "admission_id": admission_id,
        "execution_generation": execution_generation,
    })
}

/// `prompt.recheck_detached_hold`: check a held execution after automatic checks end. Same
/// generation fence as `prompt.resolve_unknown`; never discards or retries input.
pub fn prompt_recheck_detached_hold_params(
    runtime_session_id: &str,
    admission_id: &str,
    execution_generation: i64,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "admission_id": admission_id,
        "execution_generation": execution_generation,
    })
}

/// Session-scoped params for the read-only session insight methods.
pub fn session_usage_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

pub fn session_stats_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

pub fn session_account_usage_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

pub fn session_context_breakdown_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

/// `session.workspace.move`: re-home a stored session (`session_key`) to `cwd`.
pub fn session_workspace_move_params(session_key: &str, cwd: &str) -> Value {
    json!({"session_key": session_key, "cwd": cwd})
}

/// `rollback.list`: checkpoints for the session cwd; optional `/undo` span bounds.
pub fn rollback_list_params(
    runtime_session_id: &str,
    undo_since: Option<f64>,
    undo_message_id: Option<i64>,
) -> Value {
    let mut params = json!({"session_id": runtime_session_id});
    if let Some(undo_since) = undo_since {
        params["undo_since"] = json!(undo_since);
    }
    if let Some(undo_message_id) = undo_message_id {
        params["undo_message_id"] = json!(undo_message_id);
    }
    params
}

/// `rollback.restore`: restore the working tree (or one file) to a checkpoint hash.
pub fn rollback_restore_params(
    runtime_session_id: &str,
    hash: &str,
    file_path: Option<&str>,
    all: Option<bool>,
) -> Value {
    let mut params = json!({"session_id": runtime_session_id, "hash": hash});
    if let Some(file_path) = file_path.map(str::trim).filter(|path| !path.is_empty()) {
        params["file_path"] = json!(file_path);
    }
    if let Some(all) = all {
        params["all"] = json!(all);
    }
    params
}

pub fn rollback_diff_params(runtime_session_id: &str, hash: &str) -> Value {
    json!({"session_id": runtime_session_id, "hash": hash})
}

pub fn rollback_session_diff_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

/// `subagent.list`: live children owned by the runtime session.
pub fn subagent_list_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

pub fn subagent_tail_params(runtime_session_id: &str, subagent_id: &str) -> Value {
    json!({"session_id": runtime_session_id, "subagent_id": subagent_id})
}

pub fn subagent_steer_params(runtime_session_id: &str, subagent_id: &str, text: &str) -> Value {
    json!({"session_id": runtime_session_id, "subagent_id": subagent_id, "text": text})
}

pub fn subagent_interrupt_params(runtime_session_id: &str, subagent_id: &str) -> Value {
    json!({"session_id": runtime_session_id, "subagent_id": subagent_id})
}

pub fn session_control_read_params(runtime_session_id: &str) -> Value {
    json!({"session_id": runtime_session_id})
}

/// `session.control` allowlisted action with optional args (`text`, `index`). The wire always
/// carries an object for `args`, matching Desktop.
pub fn session_control_params(
    runtime_session_id: &str,
    action: &str,
    args: Option<Value>,
) -> Value {
    let args = match args {
        Some(Value::Object(map)) => Value::Object(map),
        Some(Value::Null) | None => json!({}),
        Some(other) => other,
    };
    json!({"session_id": runtime_session_id, "action": action, "args": args})
}

/// Typed args for a `session.control` action; omitted fields stay absent. The gateway contract
/// (`SessionControlArgs`, `extra="forbid"`) only defines `text` and `index`.
pub fn session_control_args(text: Option<&str>, index: Option<i64>) -> Value {
    let mut args = serde_json::Map::new();
    if let Some(text) = text {
        args.insert("text".to_owned(), json!(text));
    }
    if let Some(index) = index {
        args.insert("index".to_owned(), json!(index));
    }
    Value::Object(args)
}

/// `approval.respond` for a canonical `approval.request` event: the prompt id, the generation the
/// prompt belongs to, and the choice. This is an RPC, not a reply to a server request.
pub fn approval_respond_params(
    runtime_session_id: &str,
    execution_generation: i64,
    prompt_id: &str,
    choice: &str,
) -> Value {
    approval_respond_params_with_include(
        runtime_session_id,
        execution_generation,
        prompt_id,
        choice,
        None,
    )
}

/// `approval.respond` with a batched schedule card's job selection. The gateway contract
/// (`CanonicalApprovalParams`: `session_id`, `execution_generation`, `prompt_id`, `choice`) has no
/// `include` field and rejects unknown keys with `4001 invalid_params`, so the selection is not
/// placed on the wire; the argument is kept for callers/UI compatibility.
pub fn approval_respond_params_with_include(
    runtime_session_id: &str,
    execution_generation: i64,
    prompt_id: &str,
    choice: &str,
    _include: Option<&[i64]>,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "execution_generation": execution_generation,
        "prompt_id": prompt_id,
        "choice": choice,
    })
}

/// Answer to a legacy `approval` server request: `choice` plus optional deny `reason`. The
/// gateway's `ApprovalResult` contract (`choice`, `all`, `reason`) has no `include` field, so the
/// job selection argument is not sent on the wire.
pub fn approval_server_answer(
    choice: &str,
    _include: Option<&[i64]>,
    reason: Option<&str>,
) -> Value {
    let mut answer = json!({"choice": choice});
    if let Some(reason) = reason.map(str::trim).filter(|reason| !reason.is_empty()) {
        answer["reason"] = json!(reason);
    }
    answer
}

/// `clarify.respond` for a single clarify prompt (or a skip, whose documented answer is the empty
/// string). `answer` may also be a JSON array string for a multi-select prompt.
pub fn clarify_respond_params(
    runtime_session_id: &str,
    execution_generation: i64,
    prompt_id: &str,
    answer: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "execution_generation": execution_generation,
        "prompt_id": prompt_id,
        "answer": answer,
    })
}

/// `clarify.respond` with an empty answer asks the owner to skip the clarification. Kept as an
/// explicit builder for callers that mean "skip"; a clarify card sends the user's answer instead.
pub fn clarify_skip_params(
    runtime_session_id: &str,
    execution_generation: i64,
    prompt_id: &str,
) -> Value {
    clarify_respond_params(runtime_session_id, execution_generation, prompt_id, "")
}

/// `clarify.lock` for one question of a batch clarify prompt. `answer` is `None` for a skipped
/// question (serialized as JSON null) and a string for a picked or typed answer; the profile is
/// added by the client's profile envelope. The batch resolves after its last question is locked.
pub fn clarify_lock_params(request_id: &str, question_id: &str, answer: Option<&str>) -> Value {
    json!({
        "request_id": request_id,
        "question_id": question_id,
        "answer": answer,
    })
}

/// `session.search` request params (profile scope is added by the client envelope).
pub fn session_search_params(query: &str, limit: usize) -> Value {
    json!({"query": query, "limit": limit})
}

/// `session.export` request params. `format` is sent only when explicitly chosen.
pub fn session_export_params(session_id: &str, format: Option<&str>) -> Value {
    let mut params = json!({"session_id": session_id});
    if let Some(format) = format.map(str::trim).filter(|format| !format.is_empty()) {
        params["format"] = json!(format);
    }
    params
}

/// `session.info` request params.
pub fn session_info_params(session_id: &str) -> Value {
    json!({"session_id": session_id})
}

/// `session.active_list` request params; `current_session_id` asks which row is current.
pub fn session_active_list_params(current_session_id: Option<&str>) -> Value {
    let mut params = json!({});
    if let Some(current) = current_session_id
        .map(str::trim)
        .filter(|current| !current.is_empty())
    {
        params["current_session_id"] = json!(current);
    }
    params
}

/// `session.activate` request params (same attach snapshot as `session.resume`).
pub fn session_activate_params(session_id: &str, omit_messages: Option<bool>) -> Value {
    let mut params = json!({"session_id": session_id});
    if let Some(omit) = omit_messages {
        params["omit_messages"] = json!(omit);
    }
    params
}

/// `session.detach` request params; `end_reason` is optional and documented for the owner.
pub fn session_detach_params(
    session_id: &str,
    subscription_id: &str,
    end_reason: Option<&str>,
) -> Value {
    let mut params = json!({
        "session_id": session_id,
        "subscription_id": subscription_id,
    });
    if let Some(reason) = end_reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
    {
        params["end_reason"] = json!(reason);
    }
    params
}

/// `session.transcript` paged durable transcript request.
pub fn session_transcript_params(
    session_id: &str,
    cursor: Option<&str>,
    limit: Option<usize>,
    order: Option<&str>,
) -> Value {
    let mut params = json!({"session_id": session_id});
    if let Some(cursor) = cursor.map(str::trim).filter(|cursor| !cursor.is_empty()) {
        params["cursor"] = json!(cursor);
    }
    if let Some(limit) = limit {
        params["limit"] = json!(limit);
    }
    if let Some(order) = order
        .map(str::trim)
        .filter(|order| matches!(*order, "oldest" | "latest"))
    {
        params["order"] = json!(order);
    }
    params
}

/// `commands.catalog` request params. The active profile is added by the client's profile
/// envelope; `session_id` binds skill discovery to a session's project/workspace when present.
pub fn commands_catalog_params(session_id: Option<&str>) -> Value {
    let mut params = json!({});
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        params["session_id"] = json!(session_id);
    }
    params
}

/// `complete.slash` for the typed slash token (`/...`) or its argument text.
pub fn complete_slash_params(text: &str, session_id: Option<&str>) -> Value {
    let mut params = json!({"text": text});
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        params["session_id"] = json!(session_id);
    }
    params
}

/// `complete.path` for an `@` reference token, optionally bound to a session/cwd.
pub fn complete_path_params(word: &str, session_id: Option<&str>, cwd: Option<&str>) -> Value {
    let mut params = json!({"word": word});
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        params["session_id"] = json!(session_id);
    }
    if let Some(cwd) = cwd.map(str::trim).filter(|cwd| !cwd.is_empty()) {
        params["cwd"] = json!(cwd);
    }
    params
}

/// `slash.exec` for a slash command typed into the composer against a live runtime session.
pub fn slash_exec_params(session_id: &str, command: &str) -> Value {
    json!({"session_id": session_id, "command": command})
}

/// `command.dispatch` for a canonical command name/argument (gateway-driven directive flow).
pub fn command_dispatch_params(name: &str, arg: Option<&str>, session_id: Option<&str>) -> Value {
    let mut params = json!({"name": name});
    if let Some(arg) = arg.map(str::trim).filter(|arg| !arg.is_empty()) {
        params["arg"] = json!(arg);
    }
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        params["session_id"] = json!(session_id);
    }
    params
}

/// `prompt.history.list` request params (profile is added by the client envelope).
pub fn prompt_history_list_params() -> Value {
    json!({})
}

/// `prompt.history.add` request params: exactly the prompt text. The client envelope adds the
/// active profile just like `prompt.history.list`; no null/default fields are sent.
pub fn prompt_history_add_params(text: &str) -> Value {
    json!({"text": text})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_rpc_params_match_the_contract() {
        assert_eq!(
            session_search_params("rollback notes", 20),
            json!({"query": "rollback notes", "limit": 20})
        );
        assert_eq!(
            session_export_params("s1", Some("markdown")),
            json!({"session_id": "s1", "format": "markdown"})
        );
        assert_eq!(
            session_export_params("s1", None),
            json!({"session_id": "s1"})
        );
        assert_eq!(session_info_params("s1"), json!({"session_id": "s1"}));
        assert_eq!(session_active_list_params(None), json!({}));
        assert_eq!(
            session_active_list_params(Some("rt-1")),
            json!({"current_session_id": "rt-1"})
        );
        assert_eq!(
            session_activate_params("s1", None),
            json!({"session_id": "s1"})
        );
        assert_eq!(
            session_activate_params("s1", Some(true)),
            json!({"session_id": "s1", "omit_messages": true})
        );
        assert_eq!(
            session_detach_params("rt-1", "sub-1", None),
            json!({"session_id": "rt-1", "subscription_id": "sub-1"})
        );
        assert_eq!(
            session_detach_params("rt-1", "sub-1", Some("switching")),
            json!({"session_id": "rt-1", "subscription_id": "sub-1", "end_reason": "switching"})
        );
        assert_eq!(
            session_transcript_params("s1", None, None, None),
            json!({"session_id": "s1"})
        );
        assert_eq!(
            session_transcript_params("s1", Some("cur"), Some(50), Some("latest")),
            json!({"session_id": "s1", "cursor": "cur", "limit": 50, "order": "latest"})
        );
        assert_eq!(
            session_transcript_params("s1", None, None, Some("bad")),
            json!({"session_id": "s1"})
        );
    }

    #[test]
    fn command_and_completion_params_match_the_contract() {
        assert_eq!(commands_catalog_params(None), json!({}));
        assert_eq!(
            commands_catalog_params(Some("rt-1")),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(
            complete_slash_params("/mod", Some("rt-1")),
            json!({"text": "/mod", "session_id": "rt-1"})
        );
        assert_eq!(
            complete_path_params("@file:src", Some("rt-1"), Some("/work")),
            json!({"word": "@file:src", "session_id": "rt-1", "cwd": "/work"})
        );
        assert_eq!(complete_path_params("@", None, None), json!({"word": "@"}));
        assert_eq!(
            slash_exec_params("rt-1", "/help"),
            json!({"session_id": "rt-1", "command": "/help"})
        );
        assert_eq!(
            command_dispatch_params("model", Some("--provider anthropic"), Some("rt-1")),
            json!({"name": "model", "arg": "--provider anthropic", "session_id": "rt-1"})
        );
        assert_eq!(prompt_history_list_params(), json!({}));
        assert_eq!(
            prompt_history_add_params("  run the tests\n"),
            json!({"text": "  run the tests\n"})
        );
        assert_eq!(
            prompt_history_add_params("run the tests")
                .as_object()
                .map(|object| object.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["text".to_owned()])
        );
    }

    #[test]
    fn create_uses_canonical_source_and_request_id_only() {
        let params = create_session_params("req-1");
        let object = params.as_object().unwrap();
        assert_eq!(object.len(), 2);
        assert_eq!(params["source"], "gui");
        assert_eq!(params["request_id"], "req-1");
    }

    #[test]
    fn create_with_model_adds_only_provider_and_model() {
        let params = create_session_params_with_model("req-1", "anthropic", "claude-sonnet");
        let object = params.as_object().unwrap();
        assert_eq!(object.len(), 4);
        assert_eq!(params["source"], "gui");
        assert_eq!(params["request_id"], "req-1");
        assert_eq!(params["provider"], "anthropic");
        assert_eq!(params["model"], "claude-sonnet");
    }

    #[test]
    fn model_options_params_are_explicit_only_and_optional_session_scoped() {
        assert_eq!(
            model_options_params(None, false),
            json!({"explicit_only": true})
        );
        assert_eq!(
            model_options_params(Some("rt-1"), false),
            json!({"explicit_only": true, "session_id": "rt-1"})
        );
        assert_eq!(
            model_options_params(Some(""), true),
            json!({"explicit_only": true, "refresh": true})
        );
        assert_eq!(
            model_options_params(Some("rt-1"), true),
            json!({"explicit_only": true, "session_id": "rt-1", "refresh": true})
        );
    }

    #[test]
    fn create_with_selection_carries_reasoning_and_speed_tier() {
        let params = create_session_params_with_selection(
            "req-2",
            Some(("opencode-go", "deepseek-v4.1-flash")),
            Some("high"),
            Some("priority"),
        );
        assert_eq!(
            params,
            json!({
                "source": "gui",
                "request_id": "req-2",
                "provider": "opencode-go",
                "model": "deepseek-v4.1-flash",
                "reasoning": "high",
                "service_tier": "priority"
            })
        );
        // Empty optional values are omitted rather than sent as empty strings.
        let bare = create_session_params_with_selection("req-3", None, Some(""), Some(" "));
        assert_eq!(bare, json!({"source": "gui", "request_id": "req-3"}));
    }

    #[test]
    fn reasoning_mutation_and_fast_controls_use_the_canonical_shapes() {
        assert_eq!(
            reasoning_mutate_params("rt-1", 5, 2, "xhigh", "req-r"),
            json!({
                "session_id": "rt-1",
                "request_id": "req-r",
                "expected_revision": 5,
                "expected_generation": 2,
                "operation": "reasoning",
                "payload": {"effort": "xhigh"}
            })
        );
        assert_eq!(
            fast_config_set_params("rt-1", true),
            json!({"session_id": "rt-1", "key": "fast", "value": "fast"})
        );
        assert_eq!(
            fast_config_set_params("rt-1", false),
            json!({"session_id": "rt-1", "key": "fast", "value": "normal"})
        );
        assert_eq!(
            show_reasoning_config_set_params("rt-1", true),
            json!({"session_id": "rt-1", "key": "show_reasoning", "value": "1"})
        );
        assert_eq!(
            show_reasoning_config_set_params("rt-1", false),
            json!({"session_id": "rt-1", "key": "show_reasoning", "value": "0"})
        );
    }

    #[test]
    fn model_mutation_is_revision_and_generation_fenced() {
        let params = model_mutate_params("rt-1", 7, 3, "anthropic", "claude-sonnet", "req-m");
        assert_eq!(
            params,
            json!({
                "session_id": "rt-1",
                "request_id": "req-m",
                "expected_revision": 7,
                "expected_generation": 3,
                "operation": "model",
                "payload": {"provider": "anthropic", "model": "claude-sonnet"}
            })
        );
    }

    #[test]
    fn resume_omits_legacy_only_keys() {
        let params = resume_session_params("stored-1");
        let object = params.as_object().unwrap();
        assert_eq!(params["session_id"], "stored-1");
        assert_eq!(params["source"], "gui");
        assert_eq!(params["defer_history"], true);
        assert_eq!(params["omit_messages"], true);
        for forbidden in [
            "lazy",
            "eager_build",
            "inline_images",
            "close_on_disconnect",
        ] {
            assert!(
                !object.contains_key(forbidden),
                "legacy key {forbidden} leaked"
            );
        }
    }

    #[test]
    fn reattach_requests_the_full_snapshot() {
        let params = reattach_session_params("stored-1");
        assert_eq!(
            params,
            json!({
                "session_id": "stored-1",
                "source": "gui",
                "defer_history": false,
                "omit_messages": false
            })
        );
    }

    #[test]
    fn submit_has_no_source_or_unknown_keys() {
        let params = submit_prompt_params("rt-1", "hello", "sub-1");
        let object = params.as_object().unwrap();
        assert_eq!(object.len(), 3);
        assert_eq!(params["session_id"], "rt-1");
        assert_eq!(params["text"], "hello");
        assert_eq!(params["submission_id"], "sub-1");
        assert!(!object.contains_key("source"));
    }

    #[test]
    fn submit_with_image_attachments_uses_the_canonical_path_and_mime_batch() {
        let attachments = vec![(
            "/home/.hermes/cache/images/upload-1.png".to_owned(),
            "image/png".to_owned(),
        )];
        let params = submit_prompt_params_with_attachments("rt-1", "look", "sub-1", &attachments);
        assert_eq!(
            params,
            json!({
                "session_id": "rt-1",
                "text": "look",
                "submission_id": "sub-1",
                "attachments": [
                    {"path": "/home/.hermes/cache/images/upload-1.png", "mime": "image/png"}
                ],
            })
        );
        assert!(
            !submit_prompt_params_with_attachments("rt-1", "look", "sub-1", &[])
                .as_object()
                .unwrap()
                .contains_key("attachments")
        );
    }

    #[test]
    fn interrupt_is_generation_fenced_when_known() {
        assert_eq!(
            interrupt_params("rt-1", Some(7)),
            json!({"session_id": "rt-1", "execution_generation": 7})
        );
        assert_eq!(
            interrupt_params("rt-1", None),
            json!({"session_id": "rt-1"})
        );
    }

    #[test]
    fn approval_and_clarify_responses_carry_generation_and_prompt_id() {
        let approval = approval_respond_params("rt-1", 3, "prompt-9", "once");
        assert_eq!(
            approval,
            json!({"session_id": "rt-1", "execution_generation": 3, "prompt_id": "prompt-9", "choice": "once"})
        );
        let batched =
            approval_respond_params_with_include("rt-1", 3, "prompt-9", "once", Some(&[2, 1]));
        assert_eq!(
            batched,
            json!({"session_id": "rt-1", "execution_generation": 3, "prompt_id": "prompt-9", "choice": "once"}),
            "include is not part of CanonicalApprovalParams and must not be sent"
        );
        assert!(!batched.as_object().unwrap().contains_key("include"));
        assert_eq!(
            approval_server_answer("deny", None, Some("  no thanks  ")),
            json!({"choice": "deny", "reason": "no thanks"})
        );
        let answered = approval_server_answer("once", Some(&[1, 3]), None);
        assert_eq!(answered, json!({"choice": "once"}));
        assert!(!answered.as_object().unwrap().contains_key("include"));
    }

    #[test]
    fn pending_queue_params_match_the_canonical_contract() {
        assert_eq!(
            prompt_receipt_params("rt-1", "adm-1", None),
            json!({"session_id": "rt-1", "admission_id": "adm-1"})
        );
        assert_eq!(
            prompt_receipt_params("rt-1", "adm-1", Some(true)),
            json!({"session_id": "rt-1", "admission_id": "adm-1", "include_result": true})
        );
        assert_eq!(
            prompt_cancel_params("rt-1", "adm-1"),
            json!({"session_id": "rt-1", "admission_id": "adm-1"})
        );
        assert_eq!(
            prompt_replace_queued_params("rt-1", "adm-1", "sub-edit", "edited words"),
            json!({"session_id": "rt-1", "admission_id": "adm-1", "submission_id": "sub-edit", "text": "edited words"})
        );
        assert_eq!(
            prompt_resume_queue_params("rt-1"),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(
            prompt_resolve_unknown_params("rt-1", "lost", 4),
            json!({"session_id": "rt-1", "admission_id": "lost", "execution_generation": 4})
        );
        assert_eq!(
            prompt_recheck_detached_hold_params("rt-1", "held", 4),
            json!({"session_id": "rt-1", "admission_id": "held", "execution_generation": 4})
        );
        let clarify = clarify_skip_params("rt-1", 3, "prompt-10");
        assert_eq!(
            clarify,
            json!({"session_id": "rt-1", "execution_generation": 3, "prompt_id": "prompt-10", "answer": ""})
        );
        assert_eq!(
            clarify_respond_params("rt-1", 3, "prompt-10", "staging"),
            json!({"session_id": "rt-1", "execution_generation": 3, "prompt_id": "prompt-10", "answer": "staging"})
        );
        assert_eq!(
            clarify_lock_params("batch-1", "q1", Some("staging")),
            json!({"request_id": "batch-1", "question_id": "q1", "answer": "staging"})
        );
        assert_eq!(
            clarify_lock_params("batch-1", "q2", None),
            json!({"request_id": "batch-1", "question_id": "q2", "answer": null})
        );
        assert_eq!(
            clarify_lock_params("batch-1", "q3", Some("[\"read\",\"write\"]")),
            json!({"request_id": "batch-1", "question_id": "q3", "answer": "[\"read\",\"write\"]"})
        );
    }

    #[test]
    fn ids_are_unique_and_prefixed() {
        let a = fresh_id("sub");
        let b = fresh_id("sub");
        assert!(a.starts_with("sub-"));
        assert_ne!(a, b);
    }
    #[test]
    fn attachment_queue_steer_and_rewind_params_match_the_contract() {
        assert_eq!(
            rewind_mutate_params("rt-1", 9, 4, 42, "req-w"),
            json!({
                "session_id": "rt-1",
                "request_id": "req-w",
                "expected_revision": 9,
                "expected_generation": 4,
                "operation": "rewind",
                "payload": {"target_message_id": 42}
            })
        );
        assert_eq!(
            steer_params("rt-1", "look at the tests"),
            json!({"session_id": "rt-1", "text": "look at the tests"})
        );
        assert_eq!(
            image_attach_bytes_params("rt-1", "UE5H", "cat.png"),
            json!({"session_id": "rt-1", "content_base64": "UE5H", "filename": "cat.png"})
        );
        assert_eq!(
            file_attach_data_url_params("rt-1", "notes.md", "data:text/plain;base64,aGk="),
            json!({
                "session_id": "rt-1",
                "name": "notes.md",
                "data_url": "data:text/plain;base64,aGk="
            })
        );
    }
    #[test]
    fn profile_and_session_management_params_are_canonical() {
        assert_eq!(
            scoped_params(profiles_list_params(false), "karolina"),
            json!({"include_sessions": false, "profile": "karolina"})
        );
        assert_eq!(
            rename_mutate_params("s1", 3, "New title", "r1"),
            json!({
                "session_id": "s1",
                "request_id": "r1",
                "expected_revision": 3,
                "operation": "rename",
                "payload": {"title": "New title"}
            })
        );
        assert_eq!(
            archive_mutate_params("s1", 4, true, "r2"),
            json!({
                "session_id": "s1",
                "request_id": "r2",
                "expected_revision": 4,
                "operation": "archive",
                "payload": {"archived": true}
            })
        );
        assert_eq!(
            branch_mutate_params("s1", 5, 2, Some("Side branch"), "r3"),
            json!({
                "session_id": "s1",
                "request_id": "r3",
                "expected_revision": 5,
                "expected_generation": 2,
                "operation": "branch",
                "payload": {"title": "Side branch"}
            })
        );
        let branch_through = branch_mutate_params_with_through("s1", 5, 2, None, Some(41), "r4");
        assert_eq!(branch_through["payload"], json!({"through_message_id": 41}));
        assert_eq!(
            branch_mutate_params_with_through("s1", 5, 2, None, Some(0), "r5")["payload"],
            json!({})
        );
        assert_eq!(
            compress_mutate_params("s1", 6, 3, Some("decisions"), "r4")["payload"],
            json!({"focus": "decisions"})
        );
        assert_eq!(
            model_mutate_confirm_params("rt", 2, 1, "anthropic", "opus", "tok", "r5")["payload"],
            json!({"provider": "anthropic", "model": "opus", "confirm": "tok"})
        );
        assert_eq!(
            events_since_params("rt-1", Some(17), Some("epoch-1")),
            json!({"session_id": "rt-1", "last_seen": 17, "replay_epoch": "epoch-1"})
        );
        assert_eq!(
            profile_create_params("scout", Some("default"), Some("You are Scout.")),
            json!({"name": "scout", "clone_from": "default", "soul": "You are Scout."})
        );
        assert_eq!(
            profile_create_params("fresh", None, None),
            json!({"name": "fresh"})
        );
        assert_eq!(
            profile_soul_params("scout", "Be concise."),
            json!({"name": "scout", "soul": "Be concise."})
        );
        assert_eq!(
            profile_model_params("scout", "anthropic", "claude-opus-4.1", false),
            json!({"name": "scout", "provider": "anthropic", "model": "claude-opus-4.1"})
        );
        assert_eq!(
            profile_description_params("scout", "Finds sources."),
            json!({"name": "scout", "description": "Finds sources."})
        );
        assert_eq!(
            profile_skills_params("scout", &["browser".to_owned()]),
            json!({"name": "scout", "disabled_skills": ["browser"]})
        );
        assert_eq!(
            profile_toolsets_params("scout", &["terminal".to_owned(), "files".to_owned()]),
            json!({"name": "scout", "enabled_toolsets": ["terminal", "files"]})
        );
        assert_eq!(
            profile_toolsets_params("scout", &[]),
            json!({"name": "scout", "enabled_toolsets": []})
        );
        assert_eq!(
            profile_mcp_servers_params("scout", &["github".to_owned()]),
            json!({"name": "scout", "enabled_mcp_servers": ["github"]})
        );
        assert_eq!(
            profile_model_params("scout", "anthropic", "claude-opus-4.1", true),
            json!({
                "name": "scout",
                "provider": "anthropic",
                "model": "claude-opus-4.1",
                "confirm_expensive_model": true
            })
        );
        assert_eq!(
            profile_bot_meta_params(
                "karolina",
                json!({"color": "#6d28d9", "shape": "orb:30"}),
                Some(4)
            ),
            json!({
                "name": "karolina",
                "ui_meta": {"hermes-bots": {"color": "#6d28d9", "shape": "orb:30"}},
                "ui_meta_expected_revisions": {"hermes-bots": 4}
            })
        );
        assert_eq!(
            profile_set_asset_params("karolina", "avatar", "data:image/png;base64,AA=="),
            json!({
                "name": "karolina",
                "asset": "avatar",
                "data": "data:image/png;base64,AA=="
            })
        );
        assert_eq!(
            profile_clear_asset_params("karolina", "avatar"),
            json!({"name": "karolina", "asset": "avatar", "clear": true})
        );
        assert_eq!(
            profile_get_asset_params("karolina", "avatar"),
            json!({"name": "karolina", "asset": "avatar"})
        );
        assert_eq!(
            delete_mutate_params("rt-1", 7, 3, "req-del"),
            json!({
                "session_id": "rt-1",
                "request_id": "req-del",
                "expected_revision": 7,
                "expected_generation": 3,
                "operation": "delete",
                "payload": {}
            })
        );
    }
    #[test]
    fn insight_rollback_subagent_and_control_params_match_the_contract() {
        assert_eq!(session_usage_params("rt-1"), json!({"session_id": "rt-1"}));
        assert_eq!(session_stats_params("rt-1"), json!({"session_id": "rt-1"}));
        assert_eq!(
            session_account_usage_params("rt-1"),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(
            session_context_breakdown_params("rt-1"),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(
            session_workspace_move_params("stored-1", "/repo"),
            json!({"session_key": "stored-1", "cwd": "/repo"})
        );
        assert_eq!(
            rollback_list_params("rt-1", None, None),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(
            rollback_list_params("rt-1", Some(10.0), Some(4)),
            json!({"session_id": "rt-1", "undo_since": 10.0, "undo_message_id": 4})
        );
        assert_eq!(
            rollback_restore_params("rt-1", "abc", None, None),
            json!({"session_id": "rt-1", "hash": "abc"})
        );
        assert_eq!(
            rollback_restore_params("rt-1", "abc", Some("src/main.rs"), Some(true)),
            json!({"session_id": "rt-1", "hash": "abc", "file_path": "src/main.rs", "all": true})
        );
        assert_eq!(
            rollback_diff_params("rt-1", "abc"),
            json!({"session_id": "rt-1", "hash": "abc"})
        );
        assert_eq!(
            rollback_session_diff_params("rt-1"),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(subagent_list_params("rt-1"), json!({"session_id": "rt-1"}));
        assert_eq!(
            subagent_tail_params("rt-1", "sa-1"),
            json!({"session_id": "rt-1", "subagent_id": "sa-1"})
        );
        assert_eq!(
            subagent_steer_params("rt-1", "sa-1", "focus"),
            json!({"session_id": "rt-1", "subagent_id": "sa-1", "text": "focus"})
        );
        assert_eq!(
            subagent_interrupt_params("rt-1", "sa-1"),
            json!({"session_id": "rt-1", "subagent_id": "sa-1"})
        );
        assert_eq!(
            session_control_read_params("rt-1"),
            json!({"session_id": "rt-1"})
        );
        assert_eq!(
            session_control_params("rt-1", "goal.pause", None),
            json!({"session_id": "rt-1", "action": "goal.pause", "args": {}})
        );
        let args = session_control_args(Some("new goal"), Some(2));
        assert_eq!(args, json!({"text": "new goal", "index": 2}));
        assert!(!args.as_object().unwrap().contains_key("expected_title"));
        assert!(
            !args
                .as_object()
                .unwrap()
                .contains_key("expected_created_at")
        );
        assert_eq!(
            session_control_params("rt-1", "goal.edit", Some(args)),
            json!({"session_id": "rt-1", "action": "goal.edit", "args": {"text": "new goal", "index": 2}})
        );
    }
}
