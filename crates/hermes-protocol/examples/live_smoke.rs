//! Opt-in live model smoke: sends ONE tiny prompt in a hidden throwaway session through the
//! canonical gateway contract, prints the event sequence, then closes and prunes the stored row.
//! Requires `--confirm` because it calls the user's configured model provider.
//!
//! `cargo run -q -p hermes-protocol --example live_smoke -- --confirm`

use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use hermes_protocol::requests::{
    create_session_params, delete_mutate_params, events_since_params, fresh_id,
    reattach_session_params, submit_prompt_params,
};
use hermes_protocol::{
    ClientIdentity, Endpoint, GatewayClient, Notice, PromptSubmitResult, SessionCreateResult,
    SessionEventsSinceResult, SessionResumeResult, SessionRow, flatten_project_sessions,
    resolve_target,
};
use serde_json::json;

fn main() {
    if !std::env::args().any(|arg| arg == "--confirm") {
        eprintln!("live_smoke sends one real model prompt. Re-run with --confirm to opt in.");
        std::process::exit(2);
    }
    let mut connection = connect();
    let notices = connection.take_notices().expect("notices receiver");
    let client = connection.client.clone();

    // Hidden session: no sidebar row while it runs. The canonical owner creates the durable row on
    // the first admitted prompt, so the prompt is required for cleanup testing too.
    let created: SessionCreateResult = parse(
        client
            .request("session.create", create_session_params(&fresh_id("smoke")))
            .unwrap_or_else(|error| fail(&format!("session.create: {error}"))),
    );
    let runtime_id = created.session_id.clone();
    let stored_id = created.stored_session_id.clone();
    eprintln!(
        "created hidden session runtime={} stored={} generation={:?}",
        clip(&runtime_id, 48),
        clip(&stored_id, 48),
        created.execution_generation
    );

    let prompt = "Reply with exactly: pong";
    let submitted: PromptSubmitResult = parse(
        client
            .request(
                "prompt.submit",
                submit_prompt_params(&runtime_id, prompt, &fresh_id("sub")),
            )
            .unwrap_or_else(|error| {
                prune_now(&client, &stored_id, "after submit failure");
                fail(&format!("prompt.submit: {error}"))
            }),
    );
    eprintln!(
        "prompt accepted: status={:?} admission={:?} generation={:?}",
        submitted.status, submitted.admission_id, submitted.execution_generation
    );

    let started = Instant::now();
    let mut kinds: Vec<String> = Vec::new();
    let mut first_seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut streamed = String::new();
    let mut completed = false;
    while started.elapsed() < Duration::from_secs(90) {
        match notices.recv_timeout(Duration::from_millis(500)) {
            Ok(Notice::Event(event)) => {
                if event.session_id.as_deref() != Some(runtime_id.as_str()) {
                    continue;
                }
                if first_seen.insert(event.kind.clone()) {
                    eprintln!(
                        "  first {}: envelope_generation={:?} payload_generation={:?} seq={:?}",
                        event.kind,
                        event.execution_generation,
                        event
                            .payload
                            .get("execution_generation")
                            .and_then(|v| v.as_i64()),
                        event.seq
                    );
                }
                kinds.push(event.kind.clone());
                match event.kind.as_str() {
                    "message.delta" => {
                        if let Some(text) = event.payload.get("text").and_then(|v| v.as_str()) {
                            streamed.push_str(text);
                        }
                    }
                    "message.complete" => {
                        if let Some(text) = event.payload.get("text").and_then(|v| v.as_str())
                            && !text.is_empty()
                        {
                            streamed = text.to_owned();
                        }
                        completed = true;
                        break;
                    }
                    "approval.request" => {
                        eprintln!("unexpected approval request during plain prompt; declining");
                        if let Some(prompt_id) =
                            event.payload.get("prompt_id").and_then(|v| v.as_str())
                            && let Some(generation) = event
                                .payload
                                .get("execution_generation")
                                .and_then(|v| v.as_i64())
                        {
                            let _ = client.request(
                                "approval.respond",
                                hermes_protocol::approval_respond_params(
                                    &runtime_id,
                                    generation,
                                    prompt_id,
                                    "deny",
                                ),
                            );
                        }
                    }
                    "tool.start" | "tool.complete" => {
                        eprintln!(
                            "  {} {}",
                            event.kind,
                            event
                                .payload
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("?")
                        );
                    }
                    _ => {}
                }
            }
            Ok(Notice::ServerRequest { method, id, .. }) => {
                eprintln!("legacy server request `{method}` while waiting; declining");
                let _ = client.respond_error(
                    id,
                    -32000,
                    "live_smoke declines tool approvals; the prompt asks for no tools",
                );
            }
            Ok(Notice::UnsupportedServerRequest { method }) => {
                eprintln!("unsupported server request: {method}");
            }
            Ok(Notice::Closed { reason, .. }) => {
                eprintln!("connection closed: {reason}");
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    eprintln!(
        "events: {} ({} message events, completed={completed}, elapsed={:.1}s)",
        kinds.len(),
        kinds
            .iter()
            .filter(|kind| kind.starts_with("message."))
            .count(),
        started.elapsed().as_secs_f64()
    );
    eprintln!("assistant text: {:?}", clip(streamed.trim(), 200));

    // Verify the reconnect replay RPC shape and canonical delete against the real gateway on this
    // hidden session: resume reports the watermark, events.since accepts it, and
    // session.mutate {operation:"delete"} retires the throwaway row.
    let mut canonical_deleted = false;
    if completed {
        let snapshot = client
            .request("session.resume", reattach_session_params(&runtime_id))
            .and_then(|value| {
                serde_json::from_value::<SessionResumeResult>(value).map_err(|error| {
                    hermes_protocol::ProtocolError::InvalidFrame(error.to_string())
                })
            });
        match snapshot {
            Ok(snapshot) => {
                let replay = client
                    .request(
                        "session.events.since",
                        events_since_params(
                            &runtime_id,
                            snapshot.last_sequence,
                            snapshot.replay_epoch.as_deref(),
                        ),
                    )
                    .and_then(|value| {
                        serde_json::from_value::<SessionEventsSinceResult>(value).map_err(|error| {
                            hermes_protocol::ProtocolError::InvalidFrame(error.to_string())
                        })
                    });
                match replay {
                    Ok(replay) => eprintln!(
                        "events.since: last_seen={:?} events={} latest_seq={} truncated={} epoch_present={}",
                        snapshot.last_sequence,
                        replay.events.len(),
                        replay.latest_seq,
                        replay.truncated,
                        !replay.epoch.trim().is_empty()
                    ),
                    Err(error) => eprintln!("events.since check failed: {error}"),
                }
                match (snapshot.revision, snapshot.execution_generation) {
                    (Some(revision), Some(generation)) => {
                        let params = delete_mutate_params(
                            &snapshot.session_id,
                            revision,
                            generation,
                            &fresh_id("delete"),
                        );
                        match client.request("session.mutate", params) {
                            Ok(value) => {
                                canonical_deleted = true;
                                eprintln!(
                                    "session.mutate delete: ok revision={:?} generation={:?}",
                                    value.get("revision").and_then(serde_json::Value::as_i64),
                                    value
                                        .get("execution_generation")
                                        .and_then(serde_json::Value::as_i64)
                                );
                            }
                            Err(error) => eprintln!("session.mutate delete check failed: {error}"),
                        }
                    }
                    _ => eprintln!(
                        "session.mutate delete check skipped: snapshot lacked revision/generation"
                    ),
                }
            }
            Err(error) => eprintln!("replay snapshot check failed: {error}"),
        }
    }

    // If canonical delete did not run, fall back to the test-only prune helper. The owner refuses
    // prunes of live sessions, so try here then again from a fresh connection.
    let deleted_live = if canonical_deleted {
        1
    } else {
        prune_now(&client, &stored_id, "before disconnect")
    };
    connection.join();
    if deleted_live == 0 {
        let mut second = connect();
        let _notices = second.take_notices();
        let deleted = prune_now(&second.client, &stored_id, "after disconnect");
        if deleted > 0
            && let Ok(value) = second.client.request("projects.tree", json!({}))
            && let Ok(tree) = serde_json::from_value::<hermes_protocol::ProjectsTreeResult>(value)
        {
            let still = flatten_project_sessions(&tree, usize::MAX)
                .iter()
                .any(|row: &SessionRow| row.id == stored_id);
            eprintln!("cleanup check: hidden session still listed = {still}");
        }
        second.join();
    }
    if !completed {
        std::process::exit(1);
    }
}

fn connect() -> hermes_protocol::Connection {
    let target =
        resolve_target(&Endpoint::LocalAttach { hermes_bin: None }).unwrap_or_else(|error| {
            eprintln!("attach failed: {error}");
            std::process::exit(1);
        });
    GatewayClient::connect(target, ClientIdentity::default()).unwrap_or_else(|error| {
        eprintln!("connect failed: {error}");
        std::process::exit(1);
    })
}

/// Returns how many rows the owner reported as deleted. Hidden sessions are excluded from the
/// sidebar, so `0` here means "not deleted yet", not necessarily an error.
fn prune_now(client: &GatewayClient, stored_id: &str, when: &str) -> i64 {
    match client.request("session.prune", json!({"ids": [stored_id]})) {
        Ok(value) => {
            let deleted = value.get("deleted").and_then(|v| v.as_i64()).unwrap_or(0);
            let skipped = value.get("skipped").and_then(|v| v.as_i64()).unwrap_or(0);
            eprintln!("session.prune ({when}): deleted={deleted} skipped={skipped}");
            deleted
        }
        Err(error) => {
            eprintln!("session.prune ({when}) failed: {error}");
            0
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value)
        .unwrap_or_else(|error| fail(&format!("bad result shape: {error}")))
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn fail(message: &str) -> ! {
    eprintln!("live_smoke: {message}");
    std::process::exit(1);
}
