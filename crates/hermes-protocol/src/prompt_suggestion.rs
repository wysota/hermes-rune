//! Pure next-prompt suggestion rule shared with the Hermes Desktop/CLI composers.
//!
//! The gateway publishes `prompt.suggestion` `{text, turn_id}` after an idle turn. A replayed or
//! reordered stream must never paint an older turn's suggestion, so this reducer anchors every
//! suggestion to the newest `message.start` turn id and only accepts text after that turn's
//! `message.complete`. It performs no I/O and never logs prompt text.

use serde_json::Value;

use crate::GatewayEvent;

/// Frames that can affect the next-prompt suggestion track.
pub const PROMPT_SUGGESTION_FRAME_TYPES: [&str; 3] =
    ["message.start", "message.complete", "prompt.suggestion"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptSuggestionTrack {
    /// The newest `message.start` turn id seen, or `None` before any/without an id.
    pub turn_id: Option<String>,
    /// That turn's `message.complete` arrived.
    pub turn_done: bool,
    /// The suggestion for `turn_id`, once accepted.
    pub text: Option<String>,
    /// Esc hid this turn's suggestion; the next suggestion/turn shows again.
    pub dismissed: bool,
}

pub const EMPTY_PROMPT_SUGGESTION: PromptSuggestionTrack = PromptSuggestionTrack {
    turn_id: None,
    turn_done: false,
    text: None,
    dismissed: false,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PromptSuggestionComposerContext {
    /// An approval, clarify or other blocking prompt owns the composer.
    pub blocked: bool,
    /// A turn/compaction/queued send is in flight.
    pub busy: bool,
    /// The draft holds text.
    pub has_draft: bool,
    /// The draft holds attachments.
    pub has_attachments: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptSuggestionKeyEvent<'a> {
    pub key: &'a str,
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
    pub composing: bool,
}

impl<'a> PromptSuggestionKeyEvent<'a> {
    pub fn plain(key: &'a str) -> Self {
        Self {
            key,
            alt: false,
            ctrl: false,
            meta: false,
            shift: false,
            composing: false,
        }
    }
}

/// Apply one session stream frame in wire order. Other frame types and malformed payloads leave
/// the track unchanged.
pub fn track_prompt_suggestion(
    track: PromptSuggestionTrack,
    kind: &str,
    payload: Option<&Value>,
) -> PromptSuggestionTrack {
    match kind {
        "message.start" => {
            let turn_id = payload
                .and_then(|payload| payload.get("turn_id"))
                .and_then(Value::as_str)
                .filter(|turn_id| !turn_id.is_empty())
                .map(str::to_owned);
            PromptSuggestionTrack {
                turn_id,
                ..EMPTY_PROMPT_SUGGESTION
            }
        }
        "message.complete" => {
            if track.turn_done {
                track
            } else {
                PromptSuggestionTrack {
                    turn_done: true,
                    ..track
                }
            }
        }
        "prompt.suggestion" => {
            let Some(payload) = payload else {
                return track;
            };
            let text = payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty());
            let turn_id = payload.get("turn_id").and_then(Value::as_str);
            let (Some(text), Some(turn_id)) = (text, turn_id) else {
                return track;
            };
            if !track.turn_done || track.turn_id.as_deref() != Some(turn_id) {
                return track;
            }
            PromptSuggestionTrack {
                dismissed: false,
                text: Some(text.to_owned()),
                ..track
            }
        }
        _ => track,
    }
}

/// Convenience wrapper for a decoded gateway event.
pub fn track_prompt_suggestion_event(
    track: PromptSuggestionTrack,
    event: &GatewayEvent,
) -> PromptSuggestionTrack {
    track_prompt_suggestion(track, &event.kind, Some(&event.payload))
}

/// Esc: hide the current suggestion until the next suggestion or turn.
pub fn dismiss_prompt_suggestion(track: PromptSuggestionTrack) -> PromptSuggestionTrack {
    if track.text.is_none() || track.dismissed {
        track
    } else {
        PromptSuggestionTrack {
            dismissed: true,
            ..track
        }
    }
}

/// The ghost text to paint now, or `None` when hidden by state/composer conditions.
pub fn offered_prompt_suggestion(
    track: &PromptSuggestionTrack,
    composer: PromptSuggestionComposerContext,
) -> Option<&str> {
    if track.dismissed
        || !track.turn_done
        || composer.has_draft
        || composer.has_attachments
        || composer.busy
        || composer.blocked
    {
        return None;
    }
    track.text.as_deref()
}

/// Whether a key press accepts the painted suggestion: plain Tab or Right arrow, never during
/// IME composition, with modifiers, or while a completion menu/picker owns the keys.
pub fn accepts_prompt_suggestion(event: PromptSuggestionKeyEvent<'_>, menu_open: bool) -> bool {
    if menu_open || event.composing || event.alt || event.ctrl || event.meta || event.shift {
        return false;
    }
    matches!(event.key, "Tab" | "ArrowRight")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn start(turn_id: Option<Value>) -> (String, Value) {
        (
            "message.start".to_owned(),
            match turn_id {
                Some(turn_id) => json!({"turn_id": turn_id}),
                None => json!({}),
            },
        )
    }

    fn complete() -> (String, Value) {
        ("message.complete".to_owned(), json!({"text": "done"}))
    }

    fn suggestion(text: Value, turn_id: Value) -> (String, Value) {
        (
            "prompt.suggestion".to_owned(),
            json!({"text": text, "turn_id": turn_id}),
        )
    }

    fn feed(frames: impl IntoIterator<Item = (String, Value)>) -> PromptSuggestionTrack {
        frames
            .into_iter()
            .fold(EMPTY_PROMPT_SUGGESTION, |track, (kind, payload)| {
                track_prompt_suggestion(track, &kind, Some(&payload))
            })
    }

    fn offered(track: &PromptSuggestionTrack) -> Option<&str> {
        offered_prompt_suggestion(track, PromptSuggestionComposerContext::default())
    }

    #[test]
    fn offers_suggestion_for_newest_finished_turn_and_clears_on_next_start() {
        let track = feed([
            start(Some(json!("t1"))),
            complete(),
            suggestion(json!("run the tests"), json!("t1")),
        ]);
        assert_eq!(offered(&track), Some("run the tests"));
        assert_eq!(
            offered(&track_prompt_suggestion(
                track,
                "message.start",
                Some(&json!({"turn_id": "t2"}))
            )),
            None
        );
        // A suggestion that arrives before its turn's completion is ignored.
        let early = feed([
            start(Some(json!("t1"))),
            suggestion(json!("early"), json!("t1")),
            complete(),
        ]);
        assert_eq!(offered(&early), None);
    }

    #[test]
    fn drops_stale_foreign_and_missing_turn_ids() {
        let stale = feed([
            start(Some(json!("t1"))),
            complete(),
            start(Some(json!("t2"))),
            complete(),
            suggestion(json!("stale"), json!("t1")),
        ]);
        assert_eq!(offered(&stale), None);
        let missing = feed([start(None), complete(), suggestion(json!("x"), json!(""))]);
        assert_eq!(offered(&missing), None);
        let empty = feed([
            start(Some(json!(""))),
            complete(),
            suggestion(json!("x"), json!("")),
        ]);
        assert_eq!(offered(&empty), None);
        let null = feed([
            start(Some(Value::Null)),
            complete(),
            suggestion(json!("x"), Value::Null),
        ]);
        assert_eq!(offered(&null), None);
    }

    #[test]
    fn hides_dismissed_busy_draft_blocked_or_attached_then_reoffers() {
        let track = feed([
            start(Some(json!("t1"))),
            complete(),
            suggestion(json!("ship it"), json!("t1")),
        ]);
        for composer in [
            PromptSuggestionComposerContext {
                has_draft: true,
                ..Default::default()
            },
            PromptSuggestionComposerContext {
                has_attachments: true,
                ..Default::default()
            },
            PromptSuggestionComposerContext {
                busy: true,
                ..Default::default()
            },
            PromptSuggestionComposerContext {
                blocked: true,
                ..Default::default()
            },
        ] {
            assert_eq!(offered_prompt_suggestion(&track, composer), None);
        }
        assert_eq!(offered(&track), Some("ship it"));

        let dismissed = dismiss_prompt_suggestion(track.clone());
        assert_eq!(offered(&dismissed), None);
        // Dismissing again is idempotent.
        assert_eq!(dismiss_prompt_suggestion(dismissed.clone()), dismissed);
        // A fresh suggestion for the same finished turn brings the ghost back.
        let again = track_prompt_suggestion(
            dismissed.clone(),
            "prompt.suggestion",
            Some(&json!({"text": "new text", "turn_id": "t1"})),
        );
        assert_eq!(offered(&again), Some("new text"));
        // The next turn's suggestion shows again (a new start resets dismissed/text/done).
        let next = feed([
            start(Some(json!("t2"))),
            complete(),
            suggestion(json!("next"), json!("t2")),
        ]);
        assert_eq!(offered(&next), Some("next"));
        // Before any text, dismiss leaves the track unchanged.
        let empty = dismiss_prompt_suggestion(EMPTY_PROMPT_SUGGESTION.clone());
        assert_eq!(empty, EMPTY_PROMPT_SUGGESTION);
    }

    #[test]
    fn trims_text_ignores_other_frames_and_tolerates_malformed_raw_events() {
        let track = feed([
            start(Some(json!("t1"))),
            ("session.info".to_owned(), json!({"text": "ignored"})),
            complete(),
            suggestion(json!("  next step \n"), json!("t1")),
            (
                "prompt.suggestion".to_owned(),
                json!({"text": 3, "turn_id": "t1"}),
            ),
            ("prompt.suggestion".to_owned(), Value::Null),
            (
                "prompt.suggestion".to_owned(),
                json!({"text": "   ", "turn_id": "t1"}),
            ),
        ]);
        assert_eq!(offered(&track), Some("next step"));
        assert_eq!(
            track_prompt_suggestion(track.clone(), "prompt.suggestion", None),
            track
        );
        let raw: GatewayEvent =
            serde_json::from_value(json!({"type": "message.start", "payload": {"turn_id": "t9"}}))
                .unwrap();
        let raw = track_prompt_suggestion_event(track, &raw);
        assert_eq!(raw.turn_id.as_deref(), Some("t9"));
        assert_eq!(raw.text, None);
        assert!(!raw.turn_done);
        let raw_complete: GatewayEvent =
            serde_json::from_value(json!({"type": "message.complete"})).unwrap();
        let raw_complete = track_prompt_suggestion_event(raw, &raw_complete);
        assert!(raw_complete.turn_done);
        assert_eq!(raw_complete.turn_id.as_deref(), Some("t9"));
    }

    #[test]
    fn accepts_only_plain_tab_or_arrow_right_without_menu_or_ime() {
        assert!(accepts_prompt_suggestion(
            PromptSuggestionKeyEvent::plain("Tab"),
            false
        ));
        assert!(accepts_prompt_suggestion(
            PromptSuggestionKeyEvent::plain("ArrowRight"),
            false
        ));
        assert!(!accepts_prompt_suggestion(
            PromptSuggestionKeyEvent::plain("Tab"),
            true
        ));
        assert!(!accepts_prompt_suggestion(
            PromptSuggestionKeyEvent::plain("Enter"),
            false
        ));
        for event in [
            PromptSuggestionKeyEvent {
                alt: true,
                ..PromptSuggestionKeyEvent::plain("Tab")
            },
            PromptSuggestionKeyEvent {
                ctrl: true,
                ..PromptSuggestionKeyEvent::plain("ArrowRight")
            },
            PromptSuggestionKeyEvent {
                meta: true,
                ..PromptSuggestionKeyEvent::plain("Tab")
            },
            PromptSuggestionKeyEvent {
                shift: true,
                ..PromptSuggestionKeyEvent::plain("Tab")
            },
            PromptSuggestionKeyEvent {
                composing: true,
                ..PromptSuggestionKeyEvent::plain("Tab")
            },
        ] {
            assert!(!accepts_prompt_suggestion(event, false), "{event:?}");
        }
    }
}
