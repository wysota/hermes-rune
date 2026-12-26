//! Canonical REST path/body that sets a session's durable pin on the gateway
//! (`PATCH /api/sessions/{id}` with `{"pinned": bool}`).

use serde_json::{Value, json};

use crate::auth::encode_path_segment;

/// PATCH path for one session. The profile is selected by the connection, not by the query.
pub fn session_pin_patch_path(session_id: &str) -> String {
    format!("/api/sessions/{}", encode_path_segment(session_id.trim()))
}

/// Body accepted by the gateway's session PATCH route for a pin change.
pub fn session_pin_patch_body(pinned: bool) -> Value {
    json!({ "pinned": pinned })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_session_request_encodes_the_id_and_carries_only_the_flag() {
        assert_eq!(session_pin_patch_path("abc123"), "/api/sessions/abc123");
        assert_eq!(session_pin_patch_path(" s/1 "), "/api/sessions/s%2F1");
        assert_eq!(session_pin_patch_body(true), json!({"pinned": true}));
        assert_eq!(session_pin_patch_body(false), json!({"pinned": false}));
    }
}
