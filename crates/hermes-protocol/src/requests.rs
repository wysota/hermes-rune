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

/// `session.interrupt` on the canonical owner is generation-fenced: `execution_generation` is
/// required. It is omitted only for legacy gateways that do not advertise the field.
pub fn interrupt_params(runtime_session_id: &str, execution_generation: Option<i64>) -> Value {
    let mut params = json!({"session_id": runtime_session_id});
    if let Some(generation) = execution_generation {
        params["execution_generation"] = json!(generation);
    }
    params
}

/// `approval.respond` for a canonical `approval.request` event: the prompt id, the generation the
/// prompt belongs to, and the choice. This is an RPC, not a reply to a server request.
pub fn approval_respond_params(
    runtime_session_id: &str,
    execution_generation: i64,
    prompt_id: &str,
    choice: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "execution_generation": execution_generation,
        "prompt_id": prompt_id,
        "choice": choice,
    })
}

/// `clarify.respond` with an empty answer asks the owner to skip the clarification. The spike has
/// no clarify UI, but must answer so the owner is never left waiting until its timeout.
pub fn clarify_skip_params(
    runtime_session_id: &str,
    execution_generation: i64,
    prompt_id: &str,
) -> Value {
    json!({
        "session_id": runtime_session_id,
        "execution_generation": execution_generation,
        "prompt_id": prompt_id,
        "answer": "",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_uses_canonical_source_and_request_id_only() {
        let params = create_session_params("req-1");
        let object = params.as_object().unwrap();
        assert_eq!(object.len(), 2);
        assert_eq!(params["source"], "gui");
        assert_eq!(params["request_id"], "req-1");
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
        let clarify = clarify_skip_params("rt-1", 3, "prompt-10");
        assert_eq!(
            clarify,
            json!({"session_id": "rt-1", "execution_generation": 3, "prompt_id": "prompt-10", "answer": ""})
        );
    }

    #[test]
    fn ids_are_unique_and_prefixed() {
        let a = fresh_id("sub");
        let b = fresh_id("sub");
        assert!(a.starts_with("sub-"));
        assert_ne!(a, b);
    }
}
