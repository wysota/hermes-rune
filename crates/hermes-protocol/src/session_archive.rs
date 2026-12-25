//! Canonical REST paths/bodies for the archived-session manager and fenced restore.

use serde_json::{Value, json};

use crate::auth::encode_path_segment;
use crate::error::ProtocolError;
use crate::model::NON_CHAT_SESSION_SOURCES;

/// REST listing path for archived conversation rows (newest first, non-chat sources excluded).
pub fn archived_session_list_path(limit: usize, offset: usize, profile: Option<&str>) -> String {
    let mut path = format!(
        "/api/sessions?limit={limit}&offset={offset}&min_messages=0&archived=only&order=recent&exclude_sources={}",
        NON_CHAT_SESSION_SOURCES.join(",")
    );
    append_profile_query(&mut path, profile);
    path
}

/// Mutation snapshot path for a restore (GET current runtime revision/generation).
pub fn restore_session_snapshot_path(session_id: &str, profile: Option<&str>) -> String {
    let mut path = format!(
        "/api/sessions/{}/mutation-snapshot",
        encode_path_segment(session_id.trim())
    );
    append_profile_query(&mut path, profile);
    path
}

/// Fenced PATCH path unarchiving a session.
pub fn restore_session_patch_path(session_id: &str, profile: Option<&str>) -> String {
    let mut path = format!("/api/sessions/{}", encode_path_segment(session_id.trim()));
    append_profile_query(&mut path, profile);
    path
}

fn append_profile_query(path: &mut String, profile: Option<&str>) {
    if let Some(profile) = profile
        .map(str::trim)
        .filter(|profile| !profile.is_empty() && !profile.eq_ignore_ascii_case("default"))
    {
        path.push_str(if path.contains('?') {
            "&profile="
        } else {
            "?profile="
        });
        path.push_str(&encode_path_segment(profile));
    }
}

fn patch_profile(profile: Option<&str>) -> Option<&str> {
    profile
        .map(str::trim)
        .filter(|profile| !profile.is_empty() && !profile.eq_ignore_ascii_case("default"))
}

/// Parsed mutation snapshot fields needed for a fenced restore PATCH.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreSnapshot {
    pub revision: i64,
    pub generation: Option<i64>,
}

/// Parse a mutation snapshot, producing a readable refusal when the session disappeared or the
/// gateway omitted the revision.
pub fn parse_restore_snapshot(snapshot: &Value) -> Result<RestoreSnapshot, ProtocolError> {
    if snapshot.get("exists").and_then(Value::as_bool) == Some(false) {
        return Err(ProtocolError::Rejected(
            "That conversation is no longer available on the gateway.".to_owned(),
        ));
    }
    let revision = snapshot
        .get("runtime_revision")
        .and_then(Value::as_i64)
        .ok_or_else(|| {
            ProtocolError::Transport(
                "The gateway did not report a session revision for restore.".to_owned(),
            )
        })?;
    Ok(RestoreSnapshot {
        revision,
        generation: snapshot.get("runtime_generation").and_then(Value::as_i64),
    })
}

/// Build the fenced `session.mutate`-equivalent PATCH body for unarchiving.
pub fn restore_session_patch_body(
    profile: Option<&str>,
    snapshot: RestoreSnapshot,
    request_id: &str,
) -> Value {
    let mut body = json!({
        "archived": false,
        "request_id": request_id,
        "expected_revision": snapshot.revision,
    });
    if let Some(generation) = snapshot.generation {
        body["expected_generation"] = json!(generation);
    }
    if let Some(profile) = patch_profile(profile) {
        body["profile"] = json!(profile);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_and_restore_body_are_profile_scoped_and_safe() {
        let list = archived_session_list_path(40, 80, Some("work/1"));
        assert!(list.starts_with("/api/sessions?limit=40&offset=80&min_messages=0&archived=only&order=recent&exclude_sources="));
        assert!(list.ends_with("&profile=work%2F1"));
        assert!(!archived_session_list_path(40, 0, Some("default")).contains("profile="));
        assert_eq!(
            restore_session_snapshot_path("s/1", Some("work")),
            "/api/sessions/s%2F1/mutation-snapshot?profile=work"
        );
        assert_eq!(restore_session_patch_path("s1", None), "/api/sessions/s1");
        let snapshot = parse_restore_snapshot(&json!({
            "exists": true, "runtime_revision": 7, "runtime_generation": 3
        }))
        .unwrap();
        assert_eq!(
            snapshot,
            RestoreSnapshot {
                revision: 7,
                generation: Some(3)
            }
        );
        let body = restore_session_patch_body(Some("work"), snapshot, "req-1");
        assert_eq!(
            body,
            json!({
                "archived": false, "request_id": "req-1", "expected_revision": 7,
                "expected_generation": 3, "profile": "work"
            })
        );
        let missing = parse_restore_snapshot(&json!({"exists": false})).unwrap_err();
        assert!(missing.to_string().contains("no longer available"));
        let malformed = parse_restore_snapshot(&json!({"exists": true})).unwrap_err();
        assert!(malformed.to_string().contains("session revision"));
    }
}
