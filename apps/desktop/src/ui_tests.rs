//! Headless Rune interaction tests. They run the real layout and hit-testing path with no window.

use hermes_protocol::{ApprovalRequest, DetachedHold, Endpoint, GatewayEvent};
use rune::{Cursor, Env, Key, KeyEvent, Mods, Runtime};
use serde_json::json;

use crate::preferences::ToolActionPreview;
use crate::state::{ApprovalReply, PendingApproval, PendingServerRequest, QueuedAdmission, State};
use crate::view::view;

fn runtime(state: State, dark: bool) -> Runtime<State> {
    let mut rt = Runtime::new(
        state,
        view,
        (1240.0, 800.0),
        Env {
            scale: 1.0,
            system_dark: dark,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

fn runtime_with_size(state: State, dark: bool, size: (f32, f32)) -> Runtime<State> {
    let mut rt = Runtime::new(
        state,
        view,
        size,
        Env {
            scale: 1.0,
            system_dark: dark,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

fn element_disabled(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("element `{key}` was not found"))
        .disabled
}

fn element_text(rt: &Runtime<State>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("element `{key}` was not found"))
        .text
        .unwrap_or_default()
}

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("element `{key}` was not found"));
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
}

fn press_key(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0 / 60.0);
}

fn autopredict_runtime(dark: bool) -> Runtime<State> {
    let mut state = State::demo_scene("autopredict-history");
    state.appearance = Some(dark);
    let mut rt = runtime(state, dark);
    click(&mut rt, "composer");
    rt.frame(1.0 / 60.0);
    rt
}

#[test]
fn zoom_shortcuts_zoom_the_window_in_out_and_reset() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("typing stays focused");
    let mut rt = runtime(state, true);
    rt.on_key = Some(crate::on_key);
    click(&mut rt, "composer");
    assert_eq!(rt.zoom(), 1.0);

    let key = |key: Key, mods: Mods| KeyEvent { key, mods };
    let command = |c: char| {
        key(
            Key::Command(c),
            Mods {
                cmd: true,
                ..Mods::default()
            },
        )
    };
    rt.key(command('='));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom > 1.0);
    assert!((rt.zoom() - rt.state.zoom).abs() < 0.001);
    let zoomed = rt.state.zoom;

    rt.key(command('+'));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom > zoomed);

    let before_out = rt.state.zoom;
    rt.key(command('-'));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom < before_out);

    rt.key(command('0'));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom, 1.0);
    assert!((rt.zoom() - 1.0).abs() < 0.001);
    assert_eq!(rt.state.draft.text, "typing stays focused");

    // Ctrl+0 resets from either direction; ctrl-delivered text punctuation also works.
    rt.key(key(
        Key::Text("+".to_owned()),
        Mods {
            ctrl: true,
            cmd: true,
            ..Mods::default()
        },
    ));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom > 1.0);
    rt.key(key(
        Key::Text("0".to_owned()),
        Mods {
            ctrl: true,
            cmd: true,
            ..Mods::default()
        },
    ));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom, 1.0);
}

fn prompt_suggestion_state(text: &str) -> State {
    let mut state = State::demo_scene("empty");
    state.runtime_session = Some("rt-observer".to_owned());
    state.handle_event(GatewayEvent::new(
        "message.start",
        Some("rt-1"),
        json!({"turn_id": "turn-1"}),
    ));
    state.handle_event(GatewayEvent::new(
        "message.complete",
        Some("rt-1"),
        json!({}),
    ));
    state.handle_event(GatewayEvent::new(
        "prompt.suggestion",
        Some("rt-1"),
        json!({"text": text, "turn_id": "turn-1"}),
    ));
    state.runtime_session = Some("rt-1".to_owned());
    state
}

fn prompt_suggestion_runtime(text: &str, dark: bool) -> Runtime<State> {
    let mut state = prompt_suggestion_state(text);
    state.appearance = Some(dark);
    let mut rt = runtime(state, dark);
    click(&mut rt, "composer");
    rt.frame(1.0 / 60.0);
    rt
}

fn composer_placeholder(rt: &Runtime<State>) -> Option<String> {
    fn walk(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => {
                if map.get("key").and_then(serde_json::Value::as_str) == Some("composer") {
                    return map
                        .get("placeholder")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned);
                }
                map.values().find_map(walk)
            }
            serde_json::Value::Array(items) => items.iter().find_map(walk),
            _ => None,
        }
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&rt.accessibility_json().to_string()).ok()?;
    walk(&parsed)
}

fn has_hint(rt: &Runtime<State>) -> bool {
    rt.find("composer-prompt-suggestion-hint").is_some()
}

fn rect_of(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element `{key}`"))
        .rect
}

fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

#[test]
fn prompt_suggestion_placeholder_hint_accepts_tab_right_and_click() {
    for key in [Key::Tab, Key::Right] {
        let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
        assert_eq!(
            composer_placeholder(&rt).as_deref(),
            Some("Next step suggestion")
        );
        let hint = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer-prompt-suggestion-hint"))
            .expect("suggestion hint");
        assert_eq!(hint.role, "button");
        assert_eq!(hint.label.as_deref(), Some("Accept suggestion"));
        assert!(!rects_overlap(hint.rect, rect_of(&rt, "composer-controls"),));
        let entries = rt.state.timeline.entries().len();

        press_key(&mut rt, key, Mods::default());
        assert_eq!(rt.state.draft.text, "Next step suggestion");
        assert_eq!(rt.state.draft.focus, "Next step suggestion".len());
        assert!(rt.state.draft.focused);
        assert_eq!(rt.state.timeline.entries().len(), entries);
        assert!(!has_hint(&rt));
        assert_eq!(
            composer_placeholder(&rt).as_deref(),
            Some("Message Hermes…")
        );
        assert!(rt.find("composer-history-ghost").is_none());

        // The second Tab moves focus normally.
        press_key(&mut rt, Key::Tab, Mods::default());
        assert_eq!(rt.state.draft.text, "Next step suggestion");
        assert!(!rt.state.draft.focused);

        // Undo restores the empty draft and offers the suggestion again.
        click(&mut rt, "composer");
        press_key(
            &mut rt,
            Key::Text("z".to_owned()),
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        );
        assert_eq!(rt.state.draft.text, "");
        assert_eq!(
            composer_placeholder(&rt).as_deref(),
            Some("Next step suggestion")
        );
        assert!(has_hint(&rt));
    }

    // Clicking the hint accepts without stealing mousedown focus or sending.
    let mut rt = prompt_suggestion_runtime("Clicked suggestion", true);
    let entries = rt.state.timeline.entries().len();
    let (hx, hy) = rt.find("composer-prompt-suggestion-hint").unwrap();
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.draft.focused,
        "hint pointer-down must not steal focus"
    );
    rt.pointer_up(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "Clicked suggestion");
    assert!(rt.state.draft.focused);
    assert_eq!(rt.state.timeline.entries().len(), entries);
    assert!(!has_hint(&rt));
}

#[test]
fn prompt_suggestion_escape_typing_clear_and_enter() {
    // Typing whitespace hides it; clearing to empty brings it back.
    let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
    press_key(&mut rt, Key::Text(" ".to_owned()), Mods::default());
    assert_eq!(rt.state.draft.text, " ");
    assert!(!has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Message Hermes…")
    );
    press_key(&mut rt, Key::Backspace, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Next step suggestion")
    );

    // Enter on the empty composer neither sends nor accepts the suggestion.
    let entries = rt.state.timeline.entries().len();
    press_key(&mut rt, Key::Enter, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    assert_eq!(rt.state.timeline.entries().len(), entries);
    assert!(has_hint(&rt));

    // Escape dismisses until the next suggestion; focus stays in the composer.
    press_key(&mut rt, Key::Escape, Mods::default());
    assert!(rt.state.draft.focused);
    assert!(!has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Message Hermes…")
    );
    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "prompt.suggestion",
            Some("rt-1"),
            json!({"text": "Fresh suggestion", "turn_id": "turn-1"}),
        ));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Fresh suggestion")
    );

    // Without an offered suggestion Tab/Right/Escape are not captured.
    press_key(&mut rt, Key::Escape, Mods::default());
    assert!(!has_hint(&rt));
    press_key(&mut rt, Key::Right, Mods::default());
    assert_eq!(rt.state.draft.text, "");
}

#[test]
fn prompt_suggestion_hides_for_popup_attachment_busy_blockers_and_preference() {
    // An open completion popup owns the keys and prevents accepting the suggestion.
    let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
    rt.update(|state, tx| {
        state.completion.open = true;
        state.completion.trigger = Some(crate::state::CompletionTrigger::Slash);
        tx.instant();
    });
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    assert!(!rt.state.completion.open);
    assert!(has_hint(&rt));

    rt.update(|state, tx| {
        state.completion.open = true;
        state.completion.trigger = Some(crate::state::CompletionTrigger::At);
        tx.instant();
    });
    press_key(&mut rt, Key::Right, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    assert!(has_hint(&rt));

    rt.update(|state, tx| {
        state.completion.open = true;
        state.completion.trigger = Some(crate::state::CompletionTrigger::At);
        tx.instant();
    });
    press_key(&mut rt, Key::Escape, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    assert!(!rt.state.completion.open);
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Next step suggestion")
    );

    // Attachment, busy and blockers hide placeholder and hint immediately.
    rt.update(|state, tx| {
        state.add_pasted_image(include_bytes!("../../../fixtures/demo-cat.png").to_vec());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.attachments.is_empty());
    assert!(!has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Message Hermes…")
    );
    rt.update(|state, tx| {
        state.attachments.clear();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(has_hint(&rt));

    rt.update(|state, tx| {
        state.busy = true;
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_hint(&rt));
    rt.update(|state, tx| {
        state.busy = false;
        state.editing = Some(crate::state::EditingMessage {
            entry_id: "entry-1".to_owned(),
            row_id: None,
        });
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_hint(&rt));
    rt.update(|state, tx| {
        state.editing = None;
        state.pending_server_request = Some(crate::state::PendingServerRequest::new(
            json!("req-1"),
            "plugin.request".to_owned(),
            &json!({}),
        ));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_hint(&rt));
    rt.update(|state, tx| {
        state.pending_server_request = None;
        state.queue_edit = Some(crate::state::QueueEditState {
            admission_id: "a1".to_owned(),
            submission_id: "s1".to_owned(),
            original_text: "queued".to_owned(),
            draft: rune::TextEdit::new(""),
        });
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_hint(&rt));
    rt.update(|state, tx| {
        state.queue_edit = None;
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(has_hint(&rt));

    // Disabling autopredict removes it and returns keys; re-enabling restores it with focus.
    let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
    rt.update(|state, tx| {
        state.set_composer_autopredict(false);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_hint(&rt));
    assert!(rt.state.draft.focused);
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Message Hermes…")
    );
    rt.update(|state, tx| {
        state.set_composer_autopredict(true);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Next step suggestion")
    );
    assert!(rt.state.draft.focused);

    rt.update(|state, tx| {
        state.set_composer_autopredict(false);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    assert!(!rt.state.draft.focused);
}

#[test]
fn prompt_suggestion_up_history_popup_priority_ime_and_ghost_exclusion() {
    // Up on the empty composer opens the history popup; its keys win until it closes.
    let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
    press_key(&mut rt, Key::Up, Mods::default());
    assert!(rt.state.completion.open);
    assert_eq!(
        rt.state.completion.trigger,
        Some(crate::state::CompletionTrigger::History)
    );
    press_key(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.completion.open);
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Next step suggestion")
    );
    press_key(&mut rt, Key::Escape, Mods::default());
    assert!(!has_hint(&rt));

    // Keys during an IME composition neither accept nor dismiss the suggestion.
    let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
    rt.update(|state, tx| {
        state
            .draft
            .ime(&rune::Ime::Preedit("x".to_owned(), None, Vec::new()));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.draft.is_composing());
    press_key(&mut rt, Key::Tab, Mods::default());
    press_key(&mut rt, Key::Right, Mods::default());
    assert_ne!(rt.state.draft.text, "Next step suggestion");
    if rt.state.draft.text.is_empty() {
        assert!(has_hint(&rt));
    }

    // A non-empty draft shows only the history ghost; clearing it brings the suggestion back.
    let mut rt = prompt_suggestion_runtime("Next step suggestion", true);
    rt.update(|state, tx| {
        state.draft = rune::TextEdit::new("Explain the a");
        state.draft.focused = true;
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Message Hermes…")
    );
    assert!(rt.find("composer-history-ghost").is_some());
    rt.update(|state, tx| {
        state.draft = rune::TextEdit::new("");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "composer");
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Next step suggestion")
    );
    assert!(rt.find("composer-history-ghost").is_none());
}

#[test]
fn prompt_suggestion_renders_in_themes_narrow_windows_and_scene() {
    for dark in [true, false] {
        let rt = prompt_suggestion_runtime("Next step suggestion", dark);
        assert_eq!(
            composer_placeholder(&rt).as_deref(),
            Some("Next step suggestion")
        );
        let hint = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer-prompt-suggestion-hint"))
            .expect("hint in theme");
        assert_eq!(hint.role, "button");
        assert!(!rects_overlap(hint.rect, rect_of(&rt, "composer-controls")));
        assert!(hint.rect[0] >= 0.0 && hint.rect[0] + hint.rect[2] <= 1240.0);
        assert!(hint.rect[1] >= 0.0 && hint.rect[1] + hint.rect[3] <= 800.0);
    }

    // The hint stays whole and clear of the footer and window edge in a narrow window.
    let mut state = prompt_suggestion_state("Next step suggestion");
    state.appearance = Some(false);
    let mut rt = runtime_with_size(state, false, (420.0, 560.0));
    click(&mut rt, "composer");
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has_hint(&rt));
    let hint = rect_of(&rt, "composer-prompt-suggestion-hint");
    assert!(hint[2] > 0.0 && hint[3] > 0.0);
    assert!(hint[0] >= 0.0 && hint[0] + hint[2] <= 420.0);
    assert!(hint[1] >= 0.0 && hint[1] + hint[3] <= 560.0);
    assert!(!rects_overlap(hint, rect_of(&rt, "composer-controls")));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Next step suggestion")
    );

    // Very long suggestions are capped for the placeholder while still showing the hint.
    let long = "A very long suggestion ".repeat(80);
    let rt = prompt_suggestion_runtime(&long, true);
    let placeholder = composer_placeholder(&rt).unwrap_or_default();
    assert!(placeholder.ends_with('…'));
    assert!(placeholder.chars().count() <= 401);
    assert!(has_hint(&rt));

    // The demo scene paints the suggestion and hint on its first frame.
    let rt = runtime(State::demo_scene("autopredict-suggestion"), true);
    assert!(has_hint(&rt));
    assert_eq!(
        composer_placeholder(&rt).as_deref(),
        Some("Summarize the latest session changes and next steps")
    );
}

#[test]
fn group_room_settings_dialog_edits_routing_lead_notes_and_errors() {
    let mut rt = runtime(State::demo_scene("group-room-settings"), true);
    for key in [
        "group-settings-dialog",
        "group-settings-purpose",
        "group-settings-notes",
        "group-settings-notes-bytes",
        "group-settings-routing-everyone",
        "group-settings-routing-lead",
        "group-settings-routing-auto",
        "group-settings-lead-hermes",
        "group-settings-lead-reviewer",
        "group-settings-target",
        "group-settings-save",
        "group-settings-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert_eq!(
        element_text(&rt, "group-settings-target"),
        "room:demo-release@default"
    );
    assert!(element_text(&rt, "group-settings-purpose").contains("Release reviews"));
    assert_eq!(element_text(&rt, "group-settings-notes-bytes"), "0 / 4096");

    click(&mut rt, "group-settings-routing-lead");
    click(&mut rt, "group-settings-lead-reviewer");
    assert_eq!(
        rt.state.group_settings_routing(),
        Some(hermes_protocol::GroupRouting::Lead)
    );
    assert_eq!(rt.state.group_settings_lead_member_id(), Some("reviewer"));
    click(&mut rt, "group-settings-notes");
    rt.key(KeyEvent {
        key: Key::Text("Shared checklist".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.group_settings_dialog.as_ref().unwrap().notes.text,
        "Shared checklist"
    );

    // Over-limit UTF-8 notes show the live byte counter and block saving.
    rt.update(|state, tx| {
        state.group_settings_dialog.as_mut().unwrap().notes = rune::TextEdit::new("ą".repeat(2049));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        element_text(&rt, "group-settings-notes-bytes"),
        "4098 / 4096"
    );
    assert!(element_disabled(&rt, "group-settings-save"));
    assert!(element_text(&rt, "group-settings-error").contains("4096"));
    rt.update(|state, tx| {
        state.group_settings_dialog.as_mut().unwrap().notes =
            rune::TextEdit::new("Shared checklist");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!element_disabled(&rt, "group-settings-save"));

    click(&mut rt, "group-settings-save");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_settings_dialog.is_none());
    assert!(element_text(&rt, "group-room-notice").contains("Room settings saved."));
    let feed = rt.state.active_group_room_feed().unwrap();
    let context = feed.snapshot.as_ref().unwrap().context.clone().unwrap();
    assert_eq!(context.notes, "Shared checklist");
    assert_eq!(context.routing, hermes_protocol::GroupRouting::Lead);
    assert_eq!(context.lead_member_id, "reviewer");
    assert!(
        feed.events
            .iter()
            .any(|event| event.kind == "room.context_changed")
    );

    // Reopening reads the saved draft back; backend errors stay visible beside it.
    click(&mut rt, "group-room-action-settings");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.group_settings_dialog.as_ref().unwrap().notes.text,
        "Shared checklist"
    );
    assert_eq!(
        rt.state.group_settings_routing(),
        Some(hermes_protocol::GroupRouting::Lead)
    );
    assert_eq!(rt.state.group_settings_lead_member_id(), Some("reviewer"));
    rt.update(|state, tx| {
        state.group_settings_dialog.as_mut().unwrap().error =
            Some("Gateway refused to save room settings.".to_owned());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_text(&rt, "group-settings-error").contains("Gateway refused"));

    // The same dialog renders in the light palette.
    let mut light = State::demo_scene("group-room-settings");
    light.appearance = Some(false);
    let rt = runtime(light, false);
    assert!(rt.find("group-settings-dialog").is_some());
    assert!(rt.find("group-settings-routing-lead").is_some());
}

#[test]
fn group_room_members_dialog_locks_busy_work_and_saves_roster() {
    let rt = runtime(State::demo_scene("group-room"), true);
    assert!(element_disabled(&rt, "group-room-action-members"));
    assert!(element_text(&rt, "group-room-members-blocked").contains("active group work"));

    // An idle room opens with its saved local roster and seatable candidates.
    let mut state = State::demo_scene("group-room-empty");
    state.seed_group_capabilities_status_for_test(crate::state::GroupCapabilitiesStatus::Ready(
        hermes_protocol::assess_group_capabilities(&serde_json::json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": true,
            "authority_gateway_id": "install:demo",
            "features": ["room_identity", "monotonic_log", "replayable_disband"],
            "methods": [
                "groups.capabilities", "groups.list", "groups.state", "groups.log",
                "groups.create", "groups.rename", "groups.members.update", "groups.context",
                "groups.disband", "groups.send", "groups.stop", "groups.continue",
                "groups.retry", "groups.discard", "groups.approve",
                "groups.attachment.upload", "groups.attachment.download",
                "groups.peer.register", "groups.peer.invite", "groups.peer.revoke"
            ],
            "max_log_limit": 500,
            "seatable_profiles": ["default", "research", "programmer"]
        })),
    ));
    let mut rt = runtime(state, true);
    assert!(!element_disabled(&rt, "group-room-action-members"));
    click(&mut rt, "group-room-action-members");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-members-dialog").is_some());
    for key in [
        "group-members-search",
        "group-members-option-default",
        "group-members-option-research",
        "group-members-option-programmer",
        "group-members-count",
        "group-members-save",
        "group-members-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }

    // Removing the current lead is blocked in the dialog with the explanatory error.
    rt.update(|state, tx| {
        state.group_members_dialog.as_mut().unwrap().lead_member_id = "hermes".to_owned();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "group-members-option-default");
    assert_eq!(
        rt.state.group_members_selected(),
        ["default".to_owned(), "research".to_owned()]
    );
    assert!(element_text(&rt, "group-members-error").contains("lead in Settings"));

    // One member is invalid; two members are valid and save updates header/list/notice.
    click(&mut rt, "group-members-option-research");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.group_members_selected(), ["default".to_owned()]);
    assert!(element_text(&rt, "group-members-error").contains("at least 2"));
    assert!(element_disabled(&rt, "group-members-save"));
    click(&mut rt, "group-members-option-programmer");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.group_members_selected(),
        ["default".to_owned(), "programmer".to_owned()]
    );
    assert!(!element_disabled(&rt, "group-members-save"));
    click(&mut rt, "group-members-save");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_members_dialog.is_none());
    assert!(element_text(&rt, "group-room-notice").contains("Room members updated."));
    assert!(rt.find("group-member-hermes").is_some());
    assert!(rt.find("group-member-programmer").is_some());
    assert!(rt.find("group-member-scout").is_none());
    let feed = rt.state.active_group_room_feed().unwrap();
    assert!(
        feed.events
            .iter()
            .any(|event| event.kind == "room.members_changed")
    );
}

#[test]
fn group_room_older_gateway_after_membership_edit_shows_history_only_notice() {
    let mut state = State::demo_scene("group-room");
    state.seed_group_capabilities_status_for_test(crate::state::GroupCapabilitiesStatus::Ready(
        hermes_protocol::assess_group_capabilities(&serde_json::json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": true,
            "authority_gateway_id": "install:demo",
            "features": ["room_identity", "monotonic_log", "replayable_disband"],
            "methods": [
                "groups.capabilities", "groups.list", "groups.state", "groups.log",
                "groups.create", "groups.rename", "groups.context", "groups.disband",
                "groups.send", "groups.stop", "groups.continue", "groups.retry",
                "groups.discard", "groups.approve"
            ],
            "max_log_limit": 500,
            "seatable_profiles": ["default", "research"]
        })),
    ));
    let mut rt = runtime(state, true);
    let notice = element_text(&rt, "group-room-membership-history-only");
    assert!(notice.contains("newer gateway"), "{notice}");
    assert!(notice.contains("saved history"), "{notice}");
    assert!(notice.contains("cannot run more turns"), "{notice}");
    assert!(rt.find("group-room-action-members").is_none());
    rt.update(|state, tx| {
        state.group_composer_draft = rune::TextEdit::new("Can this run?");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_disabled(&rt, "group-composer-send"));

    // A supported gateway clears the notice and allows sending again.
    rt.update(|state, tx| {
        state.seed_group_capabilities_status_for_test(
            crate::state::GroupCapabilitiesStatus::Ready(
                hermes_protocol::assess_group_capabilities(&serde_json::json!({
                    "protocol_version": 2,
                    "driver": true,
                    "persistent_process": true,
                    "authority_gateway_id": "install:demo",
                    "features": ["room_identity", "monotonic_log", "replayable_disband"],
                    "methods": [
                        "groups.capabilities", "groups.list", "groups.state", "groups.log",
                        "groups.create", "groups.rename", "groups.members.update",
                        "groups.context", "groups.disband", "groups.send", "groups.stop",
                        "groups.continue", "groups.retry", "groups.discard", "groups.approve"
                    ],
                    "max_log_limit": 500,
                    "seatable_profiles": ["default", "research"]
                })),
            ),
        );
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-room-membership-history-only").is_none());
    assert!(rt.find("group-room-action-members").is_some());
    assert!(!element_disabled(&rt, "group-composer-send"));
}

#[test]
fn group_room_attachments_composer_history_preview_and_download_in_demo() {
    let mut rt = runtime(State::demo_scene("group-room"), true);
    for key in [
        "group-composer-attach",
        "group-composer-note",
        "group-event-1-attachments",
        "group-event-1-attachment-att_demo_shot",
        "group-event-1-attachment-att_demo_notes",
        "group-event-1-preview-att_demo_shot",
        "group-event-1-download-att_demo_shot",
        "group-event-1-download-att_demo_notes",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(element_text(&rt, "group-composer-note").contains("15 MB"));

    // Adding an attachment shows a chip; attachment-only Send is enabled and delivers the manifest.
    rt.update(|state, tx| {
        state.add_group_attachment_bytes("notes.txt".to_owned(), None, b"hello".to_vec());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-composer-attachments").is_some());
    assert!(rt.find("group-attachment-1").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("notes.txt"), "{rendered}");
    assert!(!element_disabled(&rt, "group-composer-send"));
    click(&mut rt, "group-composer-send");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_composer_attachments.is_empty());
    let feed = rt.state.active_group_room_feed().unwrap();
    let sent = feed.events.last().unwrap();
    assert_eq!(sent.payload["attachments"][0]["name"], "notes.txt");
    assert_eq!(sent.payload["attachments"][0]["kind"], "file");
    assert_eq!(sent.payload["attachments"][0]["mime"], "text/plain");

    // Add/remove chip behavior works on a fresh ready attachment.
    rt.update(|state, tx| {
        state.add_group_attachment_bytes("remove.txt".to_owned(), None, b"bye".to_vec());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-attachment-2").is_some());
    click(&mut rt, "group-attachment-remove-2");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-attachment-2").is_none());
    assert!(element_disabled(&rt, "group-composer-send"));

    // History download uses the safe Save dialog and writes bytes only after confirmation.
    click(&mut rt, "group-event-1-download-att_demo_notes");
    rt.frame(1.0 / 60.0);
    let path = std::env::temp_dir().join(format!(
        "hermes-rune-group-attachment-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    rt.resolve_file_dialog(Some(path.clone()))
        .expect("save dialog");
    rt.frame(1.0 / 60.0);
    assert_eq!(std::fs::read(&path).unwrap(), b"Release checklist\n");
    assert!(element_text(&rt, "group-download-notice").contains("Attachment saved"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn group_room_attachments_hide_upload_and_download_without_advertised_methods() {
    let mut state = State::demo_scene("group-room");
    state.seed_group_capabilities_status_for_test(crate::state::GroupCapabilitiesStatus::Ready(
        hermes_protocol::assess_group_capabilities(&serde_json::json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": true,
            "authority_gateway_id": "install:demo",
            "features": ["room_identity", "monotonic_log", "replayable_disband"],
            "methods": [
                "groups.capabilities", "groups.list", "groups.state", "groups.log",
                "groups.create", "groups.rename", "groups.members.update", "groups.context",
                "groups.disband", "groups.send", "groups.stop", "groups.continue",
                "groups.retry", "groups.discard", "groups.approve"
            ],
            "max_log_limit": 500,
            "seatable_profiles": ["default", "research"]
        })),
    ));
    let rt = runtime(state, true);
    assert!(rt.find("group-composer-attach").is_none());
    assert!(rt.find("group-event-1-attachment-att_demo_notes").is_some());
    assert!(rt.find("group-event-1-attachment-att_demo_shot").is_some());
    assert!(rt.find("group-event-1-download-att_demo_notes").is_none());
    assert!(rt.find("group-event-1-download-att_demo_shot").is_none());
    assert!(rt.find("group-event-1-preview-att_demo_shot").is_none());
}

#[test]
fn group_room_rename_and_disband_dialogs_update_or_keep_the_room() {
    let mut rt = runtime(State::demo_scene("group-room-empty"), true);
    assert_eq!(element_text(&rt, "group-room-title"), "Research sync");
    click(&mut rt, "group-room-action-rename");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-rename-dialog").is_some());
    assert_eq!(element_text(&rt, "group-rename-name"), "Research sync");

    // Empty names keep the dialog open with an inline error and disabled save.
    rt.update(|state, tx| {
        state.group_rename_dialog.as_mut().unwrap().name = rune::TextEdit::new("   ");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_text(&rt, "group-rename-error").contains("Enter a group name"));
    assert!(element_disabled(&rt, "group-rename-save"));
    click(&mut rt, "group-rename-backdrop");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_rename_dialog.is_none());

    // A valid rename closes the dialog and updates the header/notice.
    click(&mut rt, "group-room-action-rename");
    rt.frame(1.0 / 60.0);
    rt.update(|state, tx| {
        state.group_rename_dialog.as_mut().unwrap().name = rune::TextEdit::new("  Renamed sync  ");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "group-rename-save");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_rename_dialog.is_none());
    assert_eq!(element_text(&rt, "group-room-title"), "Renamed sync");
    assert!(element_text(&rt, "group-room-notice").contains("Group chat renamed."));

    // Disband confirmation shows errors without closing; a matching tombstone closes the room.
    click(&mut rt, "group-room-action-disband");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-disband-dialog").is_some());
    rt.update(|state, tx| {
        state.group_disband_dialog.as_mut().unwrap().error =
            Some("The gateway refused to disband the group chat.".to_owned());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_text(&rt, "group-disband-error").contains("refused"));
    assert!(rt.state.selected_group_room.is_some());
    rt.update(|state, tx| {
        state.group_disband_dialog.as_mut().unwrap().error = None;
        tx.instant();
    });
    click(&mut rt, "group-disband-confirm");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_disband_dialog.is_none());
    assert!(rt.state.selected_group_room.is_none());
    assert!(element_text(&rt, "groups-panel-notice").contains("disbanded"));
    assert!(rt.find("group-room-title").is_none());
}

#[test]
fn history_ghost_paints_and_accepts_only_unmodified_tab_right_end() {
    for key in [Key::Tab, Key::Right, Key::End] {
        let mut rt = autopredict_runtime(true);
        let ghost = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer-history-ghost"))
            .expect("history ghost is painted");
        assert!(ghost.inert, "ghost must pass pointer/keyboard through");
        assert_eq!(ghost.text.as_deref(), Some("Explain the approval bridge"));
        let turns = rt.state.timeline.entries().len();
        press_key(&mut rt, key, Mods::default());
        assert_eq!(rt.state.draft.text, "Explain the approval bridge");
        assert_eq!(rt.state.timeline.entries().len(), turns);
        assert!(
            rt.state.draft.focused,
            "composer keeps focus after acceptance"
        );
        assert!(rt.find("composer-history-ghost").is_none());
    }

    // A second Tab after acceptance passes through normally and leaves the composer.
    let mut rt = autopredict_runtime(true);
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the approval bridge");
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the approval bridge");
    assert!(!rt.state.draft.focused);

    // Even two Tabs before the next frame never accept twice.
    let mut rt = autopredict_runtime(true);
    rt.key(KeyEvent::from(Key::Tab));
    rt.key(KeyEvent::from(Key::Tab));
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "Explain the approval bridge");
    assert!(!rt.state.draft.focused);
}

#[test]
fn history_ghost_acceptance_is_one_undo_step() {
    let mut rt = autopredict_runtime(true);
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the approval bridge");
    press_key(
        &mut rt,
        Key::Text("z".to_owned()),
        Mods {
            ctrl: true,
            ..Mods::default()
        },
    );
    assert_eq!(rt.state.draft.text, "Explain the a");
    assert!(
        rt.find("composer-history-ghost").is_some(),
        "undoing the accepted suffix restores the matching ghost"
    );
}

#[test]
fn history_ghost_ignores_modified_keys_selection_and_composition() {
    for (key, mods) in [
        (
            Key::Tab,
            Mods {
                shift: true,
                ..Mods::default()
            },
        ),
        (
            Key::Right,
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        ),
        (
            Key::End,
            Mods {
                shift: true,
                ..Mods::default()
            },
        ),
        (
            Key::Right,
            Mods {
                alt: true,
                ..Mods::default()
            },
        ),
        (
            Key::End,
            Mods {
                cmd: true,
                ..Mods::default()
            },
        ),
    ] {
        let mut rt = autopredict_runtime(true);
        press_key(&mut rt, key, mods);
        assert_eq!(rt.state.draft.text, "Explain the a");
    }

    // Moving the caret off the end hides the ghost and keeps Tab from accepting it.
    let mut rt = autopredict_runtime(true);
    press_key(&mut rt, Key::Left, Mods::default());
    assert_eq!(rt.state.draft.focus, rt.state.draft.text.len() - 1);
    assert!(rt.find("composer-history-ghost").is_none());
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the a");

    // A non-collapsed selection hides it too.
    let mut rt = autopredict_runtime(true);
    rt.update(|state, tx| {
        state.draft.set_selection(0, 5);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-history-ghost").is_none());
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the a");

    // While an IME composition is active the ghost is hidden and keys do not accept it.
    let mut rt = autopredict_runtime(true);
    rt.update(|state, tx| {
        state
            .draft
            .ime(&rune::Ime::Preedit("x".to_owned(), None, Vec::new()));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.draft.is_composing());
    assert!(rt.find("composer-history-ghost").is_none());
    press_key(&mut rt, Key::Right, Mods::default());
    assert_ne!(rt.state.draft.text, "Explain the approval bridge");
    assert!(!rt.state.draft.text.ends_with("pproval bridge"));
}

#[test]
fn history_ghost_hides_for_popup_focus_and_preference() {
    for trigger in [
        crate::state::CompletionTrigger::Slash,
        crate::state::CompletionTrigger::At,
    ] {
        let mut rt = autopredict_runtime(true);
        rt.update(|state, tx| {
            state.completion.open = true;
            state.completion.trigger = Some(trigger);
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("composer-history-ghost").is_none());
        press_key(&mut rt, Key::Tab, Mods::default());
        assert_eq!(rt.state.draft.text, "Explain the a");
    }

    // Moving focus to another field hides the ghost without changing the draft.
    let mut rt = autopredict_runtime(true);
    press_key(
        &mut rt,
        Key::Text("f".to_owned()),
        Mods {
            ctrl: true,
            ..Mods::default()
        },
    );
    assert!(rt.find("composer-history-ghost").is_none());
    assert_eq!(rt.state.draft.text, "Explain the a");

    // Disabling Composer autopredict hides it and returns Tab to focus navigation.
    let mut rt = autopredict_runtime(true);
    rt.update(|state, tx| {
        state.set_composer_autopredict(false);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-history-ghost").is_none());
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the a");
    assert!(!rt.state.draft.focused);

    // Enabling it again brings the ghost back immediately.
    let mut rt = autopredict_runtime(true);
    rt.update(|state, tx| {
        state.set_composer_autopredict(false);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-history-ghost").is_none());
    rt.update(|state, tx| {
        state.set_composer_autopredict(true);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-history-ghost").is_some());
}

#[test]
fn history_ghost_leaves_enter_escape_and_history_popup_alone() {
    // Escape is not captured by the ghost: it neither accepts nor changes the draft.
    let mut rt = autopredict_runtime(true);
    press_key(&mut rt, Key::Escape, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the a");
    if rt.state.draft.focused {
        assert!(rt.find("composer-history-ghost").is_some());
    }

    // Enter sends the typed draft only, never the ghost suffix.
    let mut rt = autopredict_runtime(true);
    press_key(&mut rt, Key::Enter, Mods::default());
    assert!(rt.state.draft.text.is_empty());
    let sent = rt
        .state
        .timeline
        .entries()
        .iter()
        .rev()
        .find(|entry| entry.role == hermes_protocol::EntryRole::User)
        .expect("sent user entry");
    assert_eq!(sent.text, "Explain the a");
    assert!(rt.find("composer-history-ghost").is_none());

    // Up on an empty composer still opens prompt-history completions.
    let state = State::demo_scene("empty");
    assert!(state.draft.text.is_empty());
    let mut rt = runtime(state, true);
    click(&mut rt, "composer");
    press_key(&mut rt, Key::Up, Mods::default());
    assert!(rt.state.completion.open);
    assert_eq!(
        rt.state.completion.trigger,
        Some(crate::state::CompletionTrigger::History)
    );
    assert!(rt.find("composer-history-ghost").is_none());
    press_key(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.completion.open);
    assert!(rt.state.draft.text.is_empty());
}

#[test]
fn history_ghost_renders_in_both_themes_and_hides_when_it_would_wrap() {
    for dark in [true, false] {
        let rt = autopredict_runtime(dark);
        let ghost = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer-history-ghost"))
            .expect("ghost in theme");
        let field = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer"))
            .expect("composer field");
        assert!(ghost.inert);
        assert!(ghost.rect[0] == field.rect[0] && ghost.rect[1] == field.rect[1]);
        assert!((ghost.rect[2] - field.rect[2]).abs() <= 0.5);
    }

    // Attachments outside the text field do not block the plain-text ghost.
    let mut state = State::demo_scene("autopredict-history");
    state.add_pasted_image(include_bytes!("../../../fixtures/demo-cat.png").to_vec());
    assert!(!state.attachments.is_empty());
    let mut rt = runtime(state, true);
    click(&mut rt, "composer");
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("composer-history-ghost").is_some());

    // A long suffix that wraps in a narrow window is neither painted nor accepted.
    let mut state = State::demo_scene("autopredict-history");
    state.appearance = Some(false);
    let suffix = " very long continuation ".repeat(40);
    state
        .timeline
        .add_user_message(&format!("Explain the a{suffix}"), None);
    let mut rt = runtime_with_size(state, false, (420.0, 560.0));
    click(&mut rt, "composer");
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.draft.text, "Explain the a");
    assert!(rt.find("composer-history-ghost").is_none());
    press_key(&mut rt, Key::Tab, Mods::default());
    assert_eq!(rt.state.draft.text, "Explain the a");
}

#[test]
fn sidebar_shows_the_embedded_brand_logo() {
    let rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("sidebar-logo").is_some());
}

#[test]
fn demo_scene_exposes_the_primary_controls() {
    let rt = runtime(State::demo_scene("demo"), true);
    for key in [
        "composer",
        "send",
        "new-chat",
        "session-row-0",
        "session-row-1",
        "status-pill",
    ] {
        assert!(rt.find(key).is_some(), "missing accessible control `{key}`");
    }
    // The transcript is scrolled to the bottom: the composer stays visible.
    let (_, y) = rt.find("composer").unwrap();
    assert!(
        y > 600.0,
        "composer should sit at the bottom of an 800pt window, got y={y}"
    );
}

#[test]
fn typing_a_suggestion_updates_the_composer() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    assert!(rt.state.draft.text.is_empty());
    click(&mut rt, "suggestion-0");
    assert!(rt.state.draft.text.contains("tour of the codebase"));
    assert!(rt.state.timeline.is_empty());
}

#[test]
fn composer_enter_sends_and_shift_enter_or_ctrl_j_inserts_newline() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("first");
    let mut rt = runtime(state, true);
    click(&mut rt, "composer");

    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "first\n");
    assert!(rt.state.timeline.is_empty());

    rt.key(KeyEvent {
        key: Key::Command('j'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "first\n\n");
    assert!(rt.state.timeline.is_empty());

    // macOS reports Ctrl+J as Ctrl plus the text "j".
    rt.key(KeyEvent {
        key: Key::Text("j".to_owned()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "first\n\n\n");
    assert!(rt.state.timeline.is_empty());

    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.timeline.entries().len(), 2);
    assert!(rt.state.draft.text.is_empty());
}

#[test]
fn settings_updates_section_and_ready_update_banner_are_wired() {
    use crate::updater::{UpdatePhase, UpdateStatus};

    let mut state = State::demo_scene("empty");
    state.updater.status = UpdateStatus {
        phase: UpdatePhase::Ready,
        version: Some("0.2.0".to_owned()),
        ..UpdateStatus::default()
    };
    let mut rt = runtime(state, true);
    assert!(rt.find("update-banner").is_some());
    assert!(rt.find("update-restart").is_some());
    assert!(rt.find("update-later").is_some());

    click(&mut rt, "update-later");
    assert!(rt.find("update-banner").is_none());
    assert_eq!(rt.state.updater.dismissed_ready.as_deref(), Some("0.2.0"));

    click(&mut rt, "settings-button");
    assert!(rt.find("settings-panel").is_some());
    click(&mut rt, "settings-nav-updates");
    assert!(rt.find("settings-card-updates").is_some());
    assert!(rt.find("settings-check-updates").is_some());
    assert!(rt.find("settings-update-auto-on").is_some());
    assert!(rt.find("settings-update-auto-off").is_some());
    click(&mut rt, "settings-update-auto-off");
    assert!(!rt.state.updater.auto_check);
}

#[test]
fn clicking_send_creates_a_user_turn_and_a_demo_reply() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("Hello Rune");
    let mut rt = runtime(state, true);
    click(&mut rt, "send");
    let entries = rt.state.timeline.entries();
    assert_eq!(entries.len(), 2);
    assert!(entries[0].text.contains("Hello Rune"));
    assert!(entries[1].text.contains("demo reply"));
    assert!(rt.state.draft.text.is_empty());
    // A generated reply renders a fenced code block with a stable key.
    assert!(rt.find("entry-1-assistant-local-2-b3").is_some());
}

#[test]
fn approving_from_the_card_removes_it() {
    let mut rt = runtime(State::demo_scene("approval"), true);
    assert!(rt.find("approval-card").is_some());
    assert!(rt.state.pending_approval.is_some());
    click(&mut rt, "approval-once");
    assert!(rt.state.pending_approval.is_none());
    assert!(rt.find("approval-card").is_none());
    assert!(rt.state.note.as_deref().unwrap_or("").contains("once"));
}

#[test]
fn schedule_approval_card_renders_jobs_why_and_keeps_include() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    let request: ApprovalRequest = serde_json::from_value(json!({
        "kind": "approval",
        "prompt_id": "batch-1",
        "approval_kind": "schedule",
        "command": "<cronjob_manage>",
        "description": "Schedule three jobs",
        "choices": ["once", "session", "always", "deny"],
        "allow_session": true,
        "allow_permanent": true,
        "why": "Saved rule does not match.",
        "jobs": [
            {"index": 1, "name": "Check-in"},
            {"index": 2, "name": "Pack"},
            {"index": 3, "name": "Report"}
        ]
    }))
    .unwrap();
    state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, request));
    let mut rt = runtime(state, true);
    for key in [
        "approval-card",
        "approval-why",
        "approval-jobs",
        "approval-job-1",
        "approval-job-2",
        "approval-job-3",
        "approval-jobs-count",
        "approval-session",
        "approval-always",
        "approval-once",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "approval-job-2");
    assert_eq!(
        rt.state
            .pending_approval
            .as_ref()
            .unwrap()
            .include_indices(),
        vec![1, 3]
    );
    click(&mut rt, "approval-once");
    assert!(rt.state.pending_approval.is_none());
    assert!(rt.state.note.as_deref().unwrap_or("").contains("jobs 1, 3"));
}

#[test]
fn schedule_approval_card_blocks_empty_selection() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    let request: ApprovalRequest = serde_json::from_value(json!({
        "kind": "approval",
        "prompt_id": "batch-2",
        "approval_kind": "schedule",
        "command": "<cronjob_manage>",
        "description": "Schedule three jobs",
        "choices": ["once", "session", "always", "deny"],
        "allow_session": true,
        "allow_permanent": true,
        "why": "Saved rule does not match.",
        "jobs": [
            {"index": 1, "name": "Check-in"},
            {"index": 2, "name": "Pack"},
            {"index": 3, "name": "Report"}
        ]
    }))
    .unwrap();
    state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, request));
    let mut rt = runtime(state, true);
    for index in [1, 2, 3] {
        click(&mut rt, &format!("approval-job-{index}"));
    }
    click(&mut rt, "approval-once");
    assert!(rt.state.pending_approval.is_some());
    assert!(
        rt.state
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Select at least one job")
    );
    click(&mut rt, "approval-deny");
    assert!(rt.state.pending_approval.is_none());
    assert!(rt.find("approval-card").is_none());
}

#[test]
fn approval_card_honors_scope_flags_and_smart_denied() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    let request: ApprovalRequest = serde_json::from_value(json!({
        "kind": "approval",
        "prompt_id": "cmd-1",
        "approval_kind": "command",
        "command": "rm -rf /tmp/x",
        "description": "Delete temp files",
        "choices": ["once", "session", "always", "deny"],
        "allow_permanent": false,
        "allow_session": false,
        "smart_denied": true,
        "why": "Saved rule does not match.",
        "edit": {"path": "/tmp/x", "summary": "change"}
    }))
    .unwrap();
    state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, request));
    let rt = runtime(state, true);
    for key in [
        "approval-once",
        "approval-deny",
        "approval-smart-denied",
        "approval-why",
        "approval-edit",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(rt.find("approval-session").is_none());
    assert!(rt.find("approval-always").is_none());
}

#[test]
fn approval_command_editor_copies_and_cancels() {
    let mut rt = runtime(State::demo_scene("approval"), true);
    assert!(rt.find("approval-edit-toggle").is_some());
    click(&mut rt, "approval-edit-toggle");
    for key in [
        "approval-command-editor",
        "approval-command-input",
        "approval-edit-copy",
        "approval-edit-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "approval-edit-cancel");
    assert!(rt.find("approval-command-editor").is_none());
    assert!(rt.state.approval_command_draft.is_none());
}

#[test]
fn clarifying_from_the_card_selects_a_choice_and_answers() {
    let mut rt = runtime(State::demo_scene("clarify"), true);
    assert!(rt.find("clarify-card").is_some());
    assert!(rt.find("clarify-choice-0-0").is_some());
    assert!(rt.find("clarify-input-0").is_some());
    click(&mut rt, "clarify-choice-0-1");
    assert!(
        rt.state
            .pending_clarify
            .as_ref()
            .is_some_and(|pending| pending.is_selected("demo-clarify", "staging gateway"))
    );
    click(&mut rt, "clarify-submit");
    assert!(rt.state.pending_clarify.is_none());
    assert!(rt.find("clarify-card").is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Demo: answered")
    );
    assert!(
        rt.state
            .timeline
            .entries()
            .iter()
            .any(|entry| entry.text.contains("staging gateway"))
    );
}

#[test]
fn skipping_from_the_clarify_card_removes_it() {
    let mut rt = runtime(State::demo_scene("clarify"), true);
    click(&mut rt, "clarify-skip");
    assert!(rt.state.pending_clarify.is_none());
    assert!(rt.find("clarify-card").is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Demo: skipped")
    );
}

#[test]
fn device_code_signin_card_renders_code_link_and_cancel() {
    let mut state = State::demo_scene("signin-oauth");
    state.sign_in.as_mut().unwrap().device_login = Some(hermes_protocol::DeviceCodeResponse {
        device_code: "dev-secret".to_owned(),
        user_code: "ABCD-EFGH".to_owned(),
        verification_uri: "https://portal.example/device".to_owned(),
        verification_uri_complete: Some(
            "https://portal.example/device?user_code=ABCD-EFGH".to_owned(),
        ),
        expires_in: 600,
        interval: 2,
    });
    let mut rt = runtime(state, true);
    assert!(rt.find("signin-device").is_some());
    assert!(rt.find("signin-device-waiting").is_some());
    assert!(rt.find("signin-device-code").is_some());
    assert!(rt.find("signin-device-url").is_some());
    assert!(rt.find("signin-cloud-region").is_some());
    assert!(rt.find("signin-cloud-region-gateway").is_some());
    assert!(rt.find("signin-cloud-region-nous_portal").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("ABCD-EFGH"))
    );
    click(&mut rt, "signin-cloud-region-nous_portal");
    assert_eq!(rt.state.cloud_region, "nous_portal");
    assert_eq!(
        rt.state.sign_in.as_ref().unwrap().cloud_region,
        "nous_portal"
    );
    // Switching region clears an in-flight device code card.
    assert!(
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("portal.nousresearch.com"))
        }),
        "endpoint hint should show the selected Portal URL"
    );
}

#[test]
fn settings_operations_view_lists_all_modules_and_states() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::Operations;
    state.refresh_operations_module();
    let mut rt = runtime(state, true);
    assert!(rt.find("settings-card-operations").is_some());
    assert!(rt.find("operations-refresh").is_some());
    for module in hermes_protocol::operational_modules() {
        let key = format!("operations-module-{}", module.id());
        assert!(rt.find(&key).is_some(), "missing `{key}`");
    }
    assert!(rt.find("operations-content").is_some());

    click(&mut rt, "operations-module-webhooks");
    assert_eq!(
        rt.state.operations_module,
        hermes_protocol::OperationalModule::Webhooks
    );
    assert!(rt.find("operations-content").is_some());

    let mut loading = State::demo_scene("empty");
    loading.settings_open = true;
    loading.settings_section = crate::state::SettingsSection::Operations;
    loading.operations_loading = true;
    let rt = runtime(loading, true);
    assert!(rt.find("operations-loading").is_some());

    let mut failed = State::demo_scene("empty");
    failed.settings_open = true;
    failed.settings_section = crate::state::SettingsSection::Operations;
    failed.operations_error = Some("gateway refused".to_owned());
    let rt = runtime(failed, true);
    assert!(rt.find("operations-error").is_some());
}

#[test]
fn operations_actions_confirm_feedback_and_logs_pagination_render() {
    use hermes_protocol::OperationAction;

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::Operations;
    state.refresh_operations_module();
    let mut rt = runtime(state, true);

    assert!(rt.find("operations-actions").is_some());
    for key in [
        "operations-action-cron.add",
        "operations-field-cron.add-schedule",
        "operations-field-cron.add-prompt",
        "operations-action-cron.edit",
        "operations-action-cron.pause",
        "operations-action-cron.resume",
        "operations-action-cron.remove",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }

    // Missing required fields show an inline error in the UI.
    click(&mut rt, "operations-action-cron.add");
    assert!(rt.find("operations-action-error").is_some());
    rt.state
        .operations_action_draft_mut(OperationAction::CronAdd, "schedule")
        .text = "0 9 * * 1-5".to_owned();
    rt.state
        .operations_action_draft_mut(OperationAction::CronAdd, "prompt")
        .text = "Summarize inbox".to_owned();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "operations-action-cron.add");
    assert!(rt.find("operations-action-error").is_none());
    assert!(rt.find("operations-action-note").is_some());

    // Destructive action opens an inline confirmation, cancel closes it, confirm runs it.
    click(&mut rt, "operations-module-webhooks");
    assert!(rt.find("operations-action-webhooks.rotate").is_some());
    rt.state
        .operations_action_draft_mut(OperationAction::WebhookRotate, "name")
        .text = "github".to_owned();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "operations-action-webhooks.rotate");
    assert!(rt.find("operations-confirm-card").is_some());
    assert_eq!(
        rt.state.operations_action_confirm,
        Some(OperationAction::WebhookRotate)
    );
    click(&mut rt, "operations-confirm-cancel");
    assert!(rt.find("operations-confirm-card").is_none());
    click(&mut rt, "operations-action-webhooks.rotate");
    click(&mut rt, "operations-confirm-execute");
    assert!(rt.find("operations-confirm-card").is_none());
    assert!(
        rt.state
            .operations_action_note
            .as_deref()
            .unwrap_or("")
            .contains("Rotate secret skipped")
    );

    click(&mut rt, "operations-module-inbox");
    assert!(rt.find("operations-action-inbox.retry").is_some());
    rt.state
        .operations_action_draft_mut(OperationAction::InboxRetry, "session_id")
        .text = "sess-1".to_owned();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "operations-action-inbox.retry");
    assert!(rt.find("operations-confirm-card").is_none());
    assert!(
        rt.state
            .operations_action_note
            .as_deref()
            .unwrap_or("")
            .contains("Retry deliver skipped")
    );

    click(&mut rt, "operations-module-logs");
    for key in [
        "operations-logs-limit-50",
        "operations-logs-limit-100",
        "operations-logs-limit-200",
        "operations-logs-prev",
        "operations-logs-next",
        "operations-logs-offset",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "operations-logs-limit-100");
    assert_eq!(rt.state.operations_logs_limit, 100);
    rt.update(|state, tx| {
        state.operations_data = Some(json!({
            "entries": (0..100).collect::<Vec<_>>(),
            "has_more": true
        }));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "operations-logs-next");
    assert_eq!(rt.state.operations_logs_offset, 100);
    assert_eq!(rt.state.operations_logs_limit, 100);
    click(&mut rt, "operations-logs-prev");
    assert_eq!(rt.state.operations_logs_offset, 0);
}

#[test]
fn command_palette_ctrl_p_navigation_filter_mouse_and_focus_return() {
    use rune::{Key, KeyEvent, Mods};

    let state = State::demo_scene("empty");
    let mut rt = runtime(state, true);
    rt.on_key = Some(crate::on_key);
    click(&mut rt, "composer");
    rt.key(KeyEvent {
        key: Key::Command('p'),
        mods: Mods::CTRL,
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.command_palette_open);
    for key in [
        "command-palette",
        "command-palette-card",
        "palette-search",
        "palette-results",
        "palette-item-0",
        "palette-count",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let elements = rt.elements();
    assert!(elements.iter().any(|element| {
        element.key.as_deref() == Some("command-palette") && element.role == "dialog"
    }));
    let search = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("palette-search"))
        .expect("palette search");
    assert_eq!(search.role, "combobox");
    assert_eq!(search.expanded, Some(true));
    assert!(elements.iter().any(|element| {
        element.key.as_deref() == Some("palette-results") && element.role == "listbox"
    }));
    assert!(elements.iter().any(|element| element.role == "option"));
    assert_eq!(rt.presented_focus_key(), Some("palette-search"));

    // Keyboard navigation changes selection and wraps.
    let count = rt.state.palette_matches().len();
    assert!(count >= 2);
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.command_palette_selected, 1);
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.command_palette_selected, count - 1);
    rt.key(KeyEvent {
        key: Key::Home,
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.command_palette_selected, 0);

    // Typing filters the list live; no-match shows an explicit empty state.
    rt.key(KeyEvent {
        key: Key::Text("sidebar".to_owned()),
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.command_palette_query.text.contains("sidebar"),
        "typed query: {:?}",
        rt.state.command_palette_query.text
    );
    assert_eq!(rt.state.palette_matches().len(), 2);
    click(&mut rt, "palette-item-0");
    assert!(!rt.state.command_palette_open);
    assert!(rt.find("command-palette").is_none());
    assert_eq!(rt.presented_focus_key(), Some("composer"));

    // Reopen, filter to no match, then Escape restores focus.
    rt.key(KeyEvent {
        key: Key::Command('p'),
        mods: Mods::CTRL,
    });
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Text("zzzz-no-match".to_owned()),
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("palette-empty").is_some());
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.command_palette_open);
    assert_eq!(rt.presented_focus_key(), Some("composer"));

    // The same Ctrl+P shortcut works while Settings has focus and returns focus there.
    let mut settings_state = State::demo_scene("empty");
    settings_state.settings_open = true;
    let mut settings_rt = runtime(settings_state, true);
    settings_rt.on_key = Some(crate::on_key);
    click(&mut settings_rt, "settings-search");
    settings_rt.key(KeyEvent {
        key: Key::Command('p'),
        mods: Mods::CTRL,
    });
    settings_rt.frame(1.0 / 60.0);
    assert!(settings_rt.state.command_palette_open);
    assert_eq!(
        settings_rt.state.command_palette_focus_return,
        "settings-search"
    );
    settings_rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::NONE,
    });
    settings_rt.frame(1.0 / 60.0);
    assert!(!settings_rt.state.command_palette_open);
    assert_eq!(settings_rt.presented_focus_key(), Some("settings-search"));
}

#[test]
fn command_palette_app_actions_filter_and_run_settings_and_show_disabled_reason() {
    let mut state = State::demo_scene("empty");
    assert!(state.open_command_palette());
    state.command_palette_query = rune::TextEdit::new("connection");
    state.command_palette_query_changed();
    let index = state
        .palette_matches()
        .iter()
        .position(|item| item.id == "settings.connection")
        .expect("settings connection item");
    let mut rt = runtime(state, true);
    rt.on_key = Some(crate::on_key);
    assert!(rt.find(&format!("palette-item-{index}")).is_some());
    assert!(
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("Settings: Connection"))
        }),
        "settings action should be visible in filtered results"
    );
    click(&mut rt, &format!("palette-item-{index}"));
    assert!(rt.state.settings_open);
    assert_eq!(
        rt.state.settings_section,
        crate::state::SettingsSection::Connection
    );
    assert!(!rt.state.command_palette_open);
    assert!(rt.find("settings-card-connection").is_some());
    assert_eq!(rt.presented_focus_key(), Some("settings-search"));

    // Disabled commands stay visible with a reason and do not execute.
    let mut busy = State::demo_scene("empty");
    busy.busy = true;
    busy.sessions.clear();
    busy.open_command_palette();
    busy.command_palette_query = rune::TextEdit::new("new chat");
    busy.command_palette_query_changed();
    let index = busy
        .palette_matches()
        .iter()
        .position(|item| item.id == "cmd.new_chat")
        .expect("new chat item");
    let mut busy_rt = runtime(busy, true);
    busy_rt.on_key = Some(crate::on_key);
    click(&mut busy_rt, &format!("palette-item-{index}"));
    assert!(busy_rt.state.command_palette_open);
    assert!(busy_rt.state.busy);
    assert!(busy_rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("turn is running"))
    }));
}

#[test]
fn command_palette_dynamic_session_project_connection_results_render_and_act() {
    use hermes_protocol::SessionRow;

    let mut state = State::demo_scene("empty");
    state.sessions = ["s-alpha", "s-beta"]
        .into_iter()
        .map(|id| SessionRow {
            id: id.to_owned(),
            title: format!("Deploy {id}"),
            cwd: Some(format!("/work/{id}")),
            message_count: 2,
            ..SessionRow::default()
        })
        .collect();
    state.open_command_palette();
    state.command_palette_query = rune::TextEdit::new("deploy s-alpha");
    state.command_palette_query_changed();
    let index = state
        .palette_matches()
        .iter()
        .position(|item| item.id == "session.open:s-alpha")
        .expect("session item");
    let mut rt = runtime(state, true);
    rt.on_key = Some(crate::on_key);
    assert!(rt.find(&format!("palette-item-{index}")).is_some());
    assert!(rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Deploy s-alpha"))
    }));
    click(&mut rt, &format!("palette-item-{index}"));
    assert_eq!(rt.state.selected.as_deref(), Some("s-alpha"));
    assert!(!rt.state.command_palette_open);

    // Project entry opens a session in that project.
    rt.update(|state, tx| {
        state.open_command_palette();
        state.command_palette_query = rune::TextEdit::new("project");
        state.command_palette_query_changed();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let project_index = rt
        .state
        .palette_matches()
        .iter()
        .position(|item| item.id == "project.open:/work/s-beta")
        .expect("project item");
    click(&mut rt, &format!("palette-item-{project_index}"));
    assert_eq!(rt.state.selected.as_deref(), Some("s-beta"));

    // Connection entry without a token opens the editor with a clear, secret-free message.
    let mut state = State::demo_scene("empty");
    state
        .saved_connections
        .push(crate::preferences::SavedConnection {
            id: "office".to_owned(),
            label: "Office Gateway".to_owned(),
            kind: "remote".to_owned(),
            url: Some("https://office.example".to_owned()),
            auth_mode: "token".to_owned(),
            default_profile: None,
        });
    state.open_command_palette();
    state.command_palette_query = rune::TextEdit::new("office");
    state.command_palette_query_changed();
    let index = state
        .palette_matches()
        .iter()
        .position(|item| item.id == "connection.switch:office")
        .expect("connection item");
    let mut conn_rt = runtime(state, true);
    conn_rt.on_key = Some(crate::on_key);
    click(&mut conn_rt, &format!("palette-item-{index}"));
    assert!(conn_rt.state.settings_open);
    assert!(conn_rt.state.connection_dialog_open);
    assert!(
        conn_rt
            .state
            .connection_error
            .as_deref()
            .is_some_and(|error| error.contains("no token in memory"))
    );
    assert!(conn_rt.find("connection-dialog").is_some());
    assert!(conn_rt.elements().iter().any(|element| {
        element.role == "alert"
            && element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("no token in memory"))
    }));
}

#[test]
fn command_palette_recent_section_and_model_action_render() {
    let mut state = State::demo_scene("empty");
    state
        .palette_recent
        .insert("default".to_owned(), vec!["cmd.new_chat".to_owned()]);
    state.open_command_palette();
    let mut rt = runtime(state, true);
    rt.on_key = Some(crate::on_key);
    assert!(rt.find("palette-category-recent-0").is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|element| { element.text.as_deref().is_some_and(|text| text == "RECENT") })
    );
    assert!(rt.find("palette-count").is_some());
    // The model picker command is available and opens the existing picker.
    rt.update(|state, tx| {
        state.command_palette_query = rune::TextEdit::new("change model");
        state.command_palette_query_changed();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let index = rt
        .state
        .palette_matches()
        .iter()
        .position(|item| item.id == "cmd.open_model_picker")
        .expect("model command");
    click(&mut rt, &format!("palette-item-{index}"));
    assert!(rt.state.model_picker_open);
    assert!(!rt.state.command_palette_open);
}

#[test]
fn command_palette_scene_renders_in_both_themes_and_activation_happens_once() {
    for dark in [true, false] {
        let rt = runtime(State::demo_scene("palette"), dark);
        assert!(rt.find("command-palette").is_some());
        assert!(rt.find("palette-search").is_some());
        assert!(rt.find("palette-item-0").is_some());
        assert!(rt.find("palette-count").is_some());
    }
    let mut state = State::demo_scene("palette");
    state.command_palette_query = rune::TextEdit::new("left sidebar");
    state.command_palette_query_changed();
    let before = state.left_sidebar_open();
    assert_eq!(
        state.activate_command_palette_selected(),
        crate::palette::PaletteEffect::None
    );
    assert_eq!(state.left_sidebar_open(), !before);
    assert!(!state.command_palette_open);
    // A second activation after close is ignored (double Enter/click safety).
    let _ = state.activate_command_palette_selected();
    assert_eq!(state.left_sidebar_open(), !before);
}

#[test]
fn sidebar_drops_bulk_selection_and_puts_new_chat_plus_in_the_agent_pill() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("session-bulk-toggle").is_none());
    assert!(rt.find("session-bulk-bar").is_none());
    let rect = |key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    };
    let pill = rect("profile-pill");
    let plus = rect("new-chat");
    let caret = rect("profile-picker-caret");
    assert!(
        plus[0] >= pill[0]
            && plus[1] >= pill[1]
            && plus[0] + plus[2] <= pill[0] + pill[2] + 1.0
            && plus[1] + plus[3] <= pill[1] + pill[3] + 1.0,
        "the + button should sit inside the agent pill: plus={plus:?} pill={pill:?}"
    );
    assert!(
        caret[0] - (plus[0] + plus[2]) >= 12.0,
        "the + button should be spaced away from the dropdown caret: plus={plus:?} caret={caret:?}"
    );

    // The + symbol is muted at rest and turns yellow only while hovered.
    let palette = crate::theme::palette(true);
    let plus_text = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("new-chat-plus"))
            .expect("new chat plus symbol")
    };
    assert_eq!(plus_text(&rt).text_color, Some(palette.text_muted));
    rt.pointer_move(plus[0] + plus[2] * 0.5, plus[1] + plus[3] * 0.5);
    rt.frame(1.0 / 60.0);
    assert_eq!(plus_text(&rt).text_color, Some(palette.accent));
    rt.pointer_leave();
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(plus_text(&rt).text_color, Some(palette.text_muted));

    click(&mut rt, "new-chat");
    assert!(rt.state.selected.is_none());
    assert!(!rt.state.profile_picker_open);
    assert!(rt.find("profile-picker").is_none());
}

#[test]
fn session_rows_expose_ellipsis_and_context_menus_with_pin_archive_delete() {
    for key in ["session-menu-button-0", "session-menu-button-1"] {
        let rt = runtime(State::demo_scene("demo"), true);
        assert!(
            rt.find(key).is_some(),
            "missing per-row actions button `{key}`"
        );
    }

    // The ellipsis on a non-selected row selects that row and opens its action menu.
    let mut rt = runtime(State::demo_scene("demo"), true);
    click(&mut rt, "session-menu-button-1");
    assert_eq!(rt.state.selected.as_deref(), Some("demo-audit"));
    assert!(rt.find("session-menu-popup").is_some());
    for key in [
        "session-menu-pin",
        "session-menu-archive",
        "session-menu-delete",
    ] {
        assert!(rt.find(key).is_some(), "missing menu action `{key}`");
    }

    // Right-clicking a row opens its context menu without activating that session.
    let mut context = runtime(State::demo_scene("demo"), true);
    let (x, y) = context.find("session-row-1").expect("second session row");
    context.secondary_down(x, y);
    context.secondary_up(x, y);
    context.frame(1.0 / 60.0);
    context.frame(1.0 / 60.0);
    assert_eq!(context.state.selected.as_deref(), Some("demo-rust"));
    assert_eq!(
        context.state.session_menu_session.as_deref(),
        Some("demo-audit")
    );
    assert!(
        context
            .state
            .session_menu_anchor
            .starts_with("session-card-")
    );
    assert!(context.find("session-menu-popup").is_some());
    assert!(context.find("session-menu-pin").is_some());
    assert!(context.find("session-menu-archive").is_some());
    assert!(context.find("session-menu-delete").is_some());

    // Pinning the targeted row keeps the active session unchanged.
    click(&mut context, "session-menu-pin");
    assert_eq!(context.state.selected.as_deref(), Some("demo-rust"));
    assert!(context.state.is_session_pinned("demo-audit"));
    assert!(context.find("pinned-sessions-header").is_some());

    // Context-menu archive removes the targeted row into the archive view, keeping the active one.
    let mut archive = runtime(State::demo_scene("demo"), true);
    let (x, y) = archive.find("session-row-1").expect("second session row");
    archive.secondary_down(x, y);
    archive.secondary_up(x, y);
    archive.frame(1.0 / 60.0);
    archive.frame(1.0 / 60.0);
    click(&mut archive, "session-menu-archive");
    assert_eq!(archive.state.selected.as_deref(), Some("demo-rust"));
    assert!(
        archive
            .state
            .sessions
            .iter()
            .all(|row| row.id != "demo-audit")
    );
    assert!(
        archive
            .state
            .archived_sessions
            .iter()
            .any(|row| row.id == "demo-audit")
    );

    // The same context menu can delete a non-active session after the inline confirmation.
    let mut delete = runtime(State::demo_scene("demo"), true);
    let (x, y) = delete.find("session-row-1").expect("second session row");
    delete.secondary_down(x, y);
    delete.secondary_up(x, y);
    delete.frame(1.0 / 60.0);
    delete.frame(1.0 / 60.0);
    click(&mut delete, "session-menu-delete");
    delete.settle_all();
    for _ in 0..60 {
        delete.frame(1.0 / 60.0);
    }
    assert_eq!(delete.state.selected.as_deref(), Some("demo-rust"));
    assert!(delete.find("session-delete-panel").is_some());
    assert!(delete.find("session-menu-popup").is_none());
    click(&mut delete, "session-delete-confirm");
    assert_eq!(delete.state.selected.as_deref(), Some("demo-rust"));
    assert!(
        delete
            .state
            .sessions
            .iter()
            .all(|row| row.id != "demo-audit")
    );
}

#[test]
fn operations_cron_panel_renders_schedule_jobs_and_empty_state() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::Operations;
    state.refresh_operations_module();
    let mut rt = runtime(state, true);

    for key in [
        "cron-panel",
        "cron-summary",
        "cron-job-job-morning",
        "cron-job-job-morning-name",
        "cron-job-job-morning-schedule",
        "cron-job-job-morning-next",
        "cron-job-job-morning-last",
        "cron-job-job-morning-status",
        "cron-job-job-weekly",
        "cron-job-job-weekly-status",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let texts: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(texts.iter().any(|text| text.contains("Morning brief")));
    assert!(texts.iter().any(|text| text.contains("0 9 * * 1-5")));
    assert!(texts.iter().any(|text| text.contains("Paused")));
    assert!(
        texts
            .iter()
            .any(|text| text.contains("Summarize today's inbox"))
    );
    assert!(
        texts.iter().all(|text| !text.contains("demo-secret")),
        "cron panel leaked a redacted field"
    );

    rt.update(|state, tx| {
        state.operations_data = Some(json!({"jobs": []}));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("cron-empty").is_some());
}

#[test]
fn operations_logs_panel_renders_filters_entries_expansion_and_states() {
    use crate::state::SettingsSection;
    use hermes_protocol::OperationalModule;

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(SettingsSection::Operations);
    state.select_operations_module(OperationalModule::Logs);
    let mut rt = runtime_with_size(state, true, (1240.0, 2600.0));
    for key in [
        "operations-module-logs",
        "operations-refresh",
        "operations-logs-panel",
        "operations-logs-count",
        "operations-logs-filters",
        "operations-logs-level-all",
        "operations-logs-level-debug",
        "operations-logs-level-info",
        "operations-logs-level-warn",
        "operations-logs-level-error",
        "operations-logs-filter",
        "operations-logs-clear-filters",
        "operations-logs-entry-0",
        "operations-logs-entry-0-level",
        "operations-logs-entry-0-time",
        "operations-logs-entry-0-source",
        "operations-logs-entry-0-message",
        "operations-logs-entry-0-metadata",
        "operations-logs-entry-1",
        "operations-logs-entry-2",
        "operations-logs-entry-2-level",
        "operations-logs-entry-2-message",
        "operations-logs-entry-2-metadata",
        "operations-logs-expand-2",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let texts = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let message_text = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .iter()
            .filter(|element| element.key.as_deref() == Some(key))
            .find_map(|element| element.text.clone())
            .unwrap_or_default()
    };
    let rendered = texts(&rt);
    assert!(rendered.contains("4 entries"), "{rendered}");
    assert!(rendered.contains("2026-12-25T09:00:00Z"), "{rendered}");
    assert!(rendered.contains("scheduler"), "{rendered}");
    assert!(rendered.contains("Slow job tick took 2.4 s"), "{rendered}");
    assert!(rendered.contains("WARN"), "{rendered}");
    assert!(rendered.contains("ERROR"), "{rendered}");
    assert!(rendered.contains("••••"), "{rendered}");
    assert!(rendered.contains("Task failed after retry"), "{rendered}");
    assert!(
        !rendered.contains("demo-secret"),
        "logs panel leaked redacted fields: {rendered}"
    );
    assert!(!message_text(&rt, "operations-logs-entry-2-message").contains("queued prompt."));
    click(&mut rt, "operations-logs-expand-2");
    assert!(rt.state.operations_logs_expanded.contains(&2));
    assert!(message_text(&rt, "operations-logs-entry-2-message").contains("queued prompt."));
    assert!(rt.find("operations-logs-expand-2").is_some());
    click(&mut rt, "operations-logs-expand-2");
    assert!(!rt.state.operations_logs_expanded.contains(&2));
    assert!(!message_text(&rt, "operations-logs-entry-2-message").contains("queued prompt."));

    click(&mut rt, "operations-logs-level-error");
    assert_eq!(rt.state.operations_logs_level, "error");
    let filtered = texts(&rt);
    assert!(filtered.contains("Showing 1 of 4 entries"), "{filtered}");
    assert!(rt.find("operations-logs-entry-2").is_some());
    assert!(rt.find("operations-logs-entry-1").is_none());
    assert!(rt.find("operations-logs-entry-0").is_none());

    click(&mut rt, "operations-logs-level-all");
    rt.update(|s, tx| {
        s.operations_logs_query = rune::TextEdit::new("scheduler");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let query = texts(&rt);
    assert!(query.contains("Showing 1 of 4 entries"), "{query}");
    assert!(rt.find("operations-logs-entry-1").is_some());
    assert!(rt.find("operations-logs-entry-0").is_none());
    assert!(message_text(&rt, "operations-logs-entry-1-message").contains("Slow job tick"));
    click(&mut rt, "operations-logs-clear-filters");
    assert_eq!(rt.state.operations_logs_level, "all");
    assert!(rt.state.operations_logs_query.text.is_empty());
    assert!(texts(&rt).contains("4 entries"));
    assert!(rt.find("operations-logs-entry-0").is_some());

    rt.update(|s, tx| {
        s.operations_logs_query = rune::TextEdit::new("no-such-log-entry");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("operations-logs-no-match").is_some());

    rt.update(|s, tx| {
        s.operations_data = Some(json!({"entries": []}));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("operations-logs-empty").is_some());

    let mut loading = State::demo_scene("empty");
    loading.settings_open = true;
    loading.settings_section = SettingsSection::Operations;
    loading.operations_module = OperationalModule::Logs;
    loading.operations_loading = true;
    let rt = runtime(loading, true);
    assert!(rt.find("operations-refresh").is_some());
    assert!(rt.find("operations-loading").is_some());

    let mut failed = State::demo_scene("empty");
    failed.settings_open = true;
    failed.settings_section = SettingsSection::Operations;
    failed.operations_module = OperationalModule::Logs;
    failed.operations_error = Some("logs refused".to_owned());
    let rt = runtime(failed, true);
    assert!(rt.find("operations-error").is_some());
    let failed_text = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(failed_text.contains("logs refused"), "{failed_text}");
}

#[test]
fn operations_logs_panel_limits_rows_and_expands_long_messages() {
    use crate::state::SettingsSection;
    use hermes_protocol::OperationalModule;

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(SettingsSection::Operations);
    state.select_operations_module(OperationalModule::Logs);
    let entries: Vec<serde_json::Value> = (0..30)
        .map(|index| {
            let message = if index == 0 {
                format!("START-MARKER-{}TAIL-MARKER", "x".repeat(300))
            } else {
                format!("log entry {index}")
            };
            json!({
                "id": format!("entry-{index}"),
                "timestamp": format!("2026-12-25T09:00:{index:02}Z"),
                "level": "info",
                "source": "test",
                "message": message
            })
        })
        .collect();
    state.operations_data = Some(json!({ "entries": entries, "limit": 50, "offset": 0 }));
    let mut rt = runtime_with_size(state, true, (1240.0, 5000.0));
    assert!(rt.find("operations-logs-entry-0").is_some());
    assert!(rt.find("operations-logs-entry-24").is_some());
    assert!(rt.find("operations-logs-entry-25").is_none());
    assert!(rt.find("operations-logs-show-all").is_some());
    let texts = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let message_text = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .iter()
            .filter(|element| element.key.as_deref() == Some(key))
            .find_map(|element| element.text.clone())
            .unwrap_or_default()
    };
    let rendered = texts(&rt);
    assert!(rendered.contains("Showing 25 of 30 entries"), "{rendered}");
    assert!(!message_text(&rt, "operations-logs-entry-0-message").contains("TAIL-MARKER"));
    assert!(rt.find("operations-logs-expand-0").is_some());
    click(&mut rt, "operations-logs-expand-0");
    assert!(message_text(&rt, "operations-logs-entry-0-message").contains("TAIL-MARKER"));
    click(&mut rt, "operations-logs-show-all");
    assert!(rt.find("operations-logs-entry-25").is_some());
    assert!(rt.find("operations-logs-entry-29").is_some());
    assert!(rt.find("operations-logs-show-less").is_some());
    assert!(texts(&rt).contains("30 entries"));
    click(&mut rt, "operations-logs-show-less");
    assert!(!rt.state.operations_logs_show_all);
    assert!(rt.find("operations-logs-entry-25").is_none());

    rt.update(|s, tx| {
        s.operations_logs_query = rune::TextEdit::new("TAIL-MARKER");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let filtered = texts(&rt);
    assert!(filtered.contains("Showing 1 of 30 entries"), "{filtered}");
    assert!(message_text(&rt, "operations-logs-entry-0-message").contains("TAIL-MARKER"));
    assert!(!message_text(&rt, "operations-logs-entry-1-message").contains("log entry 1"));
}

#[test]
fn operations_usage_billing_panel_renders_summary_sections_and_states() {
    use crate::state::{SettingsSection, UsageBillingSectionState, UsageBillingSections};
    use hermes_protocol::OperationalModule;

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(SettingsSection::Operations);
    state.select_operations_module(OperationalModule::UsageBilling);
    let mut rt = runtime_with_size(state, true, (1240.0, 2400.0));
    for key in [
        "operations-module-usage_billing",
        "operations-refresh",
        "usage-billing-panel",
        "usage-billing-heading",
        "usage-billing-cards",
        "usage-billing-card-tokens",
        "usage-billing-input-tokens",
        "usage-billing-output-tokens",
        "usage-billing-total-tokens",
        "usage-billing-card-cost",
        "usage-billing-cost-usd",
        "usage-billing-period",
        "usage-billing-card-plan",
        "usage-billing-plan",
        "usage-billing-credits-remaining",
        "usage-billing-renewal",
        "usage-billing-subscription-status",
        "usage-billing-section-usage",
        "usage-billing-section-usage-ready",
        "usage-billing-section-billing",
        "usage-billing-section-billing-ready",
        "usage-billing-section-subscription",
        "usage-billing-section-subscription-ready",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "182,400",
        "42,100",
        "224,500",
        "$1.87",
        "this month",
        "plus",
        "$12.45",
        "2027-01-01",
        "active",
    ] {
        assert!(
            rendered.contains(expected),
            "usage billing panel missing `{expected}`: {rendered}"
        );
    }
    assert!(
        !rendered.contains("demo-secret"),
        "usage billing panel leaked redacted fields: {rendered}"
    );
    click(&mut rt, "operations-refresh");
    assert!(rt.find("usage-billing-panel").is_some());
    assert!(rt.find("operations-action-error").is_none());

    // Partial responses keep their own section states and render available summary values.
    let mut partial = State::demo_scene("empty");
    partial.settings_open = true;
    partial.set_settings_section(SettingsSection::Operations);
    partial.select_operations_module(OperationalModule::UsageBilling);
    let sections = UsageBillingSections {
        usage: UsageBillingSectionState::Ready(json!({
            "input_tokens": "1000",
            "output_tokens": "250",
            "total_tokens": "1250",
            "cost_usd": "0.000125",
            "period": "today"
        })),
        billing: UsageBillingSectionState::Unavailable(
            "This gateway does not provide `billing.status`.".to_owned(),
        ),
        subscription: UsageBillingSectionState::Error("permission denied".to_owned()),
    };
    partial.operations_data = Some(sections.to_value());
    partial.usage_billing = Some(sections);
    let rt = runtime_with_size(partial, true, (1240.0, 2400.0));
    assert!(rt.find("usage-billing-panel").is_some());
    assert!(rt.find("usage-billing-section-usage-ready").is_some());
    assert!(
        rt.find("usage-billing-section-billing-unavailable")
            .is_some()
    );
    assert!(
        rt.find("usage-billing-section-subscription-error")
            .is_some()
    );
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("1,000"), "{rendered}");
    assert!(rendered.contains("$0.000125"), "{rendered}");
    assert!(rendered.contains("billing.status"), "{rendered}");
    assert!(rendered.contains("permission denied"), "{rendered}");

    // Explicit empty, loading and error states for the module view.
    let mut empty = State::demo_scene("empty");
    empty.settings_open = true;
    empty.set_settings_section(SettingsSection::Operations);
    empty.select_operations_module(OperationalModule::UsageBilling);
    let empty_sections = UsageBillingSections {
        usage: UsageBillingSectionState::Unavailable("missing usage".to_owned()),
        billing: UsageBillingSectionState::Unavailable("missing billing".to_owned()),
        subscription: UsageBillingSectionState::Unavailable("missing subscription".to_owned()),
    };
    empty.operations_data = Some(empty_sections.to_value());
    empty.usage_billing = Some(empty_sections);
    let rt = runtime_with_size(empty, true, (1240.0, 2000.0));
    assert!(rt.find("usage-billing-empty").is_some());
    assert!(rt.find("usage-billing-section-usage-unavailable").is_some());

    let mut loading = State::demo_scene("empty");
    loading.settings_open = true;
    loading.settings_section = SettingsSection::Operations;
    loading.operations_module = OperationalModule::UsageBilling;
    loading.operations_loading = true;
    let rt = runtime(loading, true);
    assert!(rt.find("operations-loading").is_some());

    let mut failed = State::demo_scene("empty");
    failed.settings_open = true;
    failed.settings_section = SettingsSection::Operations;
    failed.operations_module = OperationalModule::UsageBilling;
    failed.operations_error = Some("billing refused".to_owned());
    let rt = runtime(failed, true);
    assert!(rt.find("operations-error").is_some());
}

#[test]
fn workspace_file_browser_lists_folders_breadcrumbs_and_states() {
    let mut state = State::demo_scene("demo");
    state.open_files_tab();
    let mut rt = runtime(state, true);
    for key in [
        "right-sidebar-open-files",
        "right-sidebar-files",
        "files-breadcrumb",
        "files-up",
        "files-refresh",
        "files-entry-0",
        "files-entry-1",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let texts = |rt: &Runtime<State>| {
        rt.elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let rendered = texts(&rt);
    assert!(rendered.contains("src"), "{rendered}");
    assert!(rendered.contains("README.md"), "{rendered}");
    // assets (0), src (1), Cargo.toml, README.md, large.log
    click(&mut rt, "files-entry-1");
    assert_eq!(rt.state.files.current_path, "src");
    let rendered = texts(&rt);
    assert!(rendered.contains("main.rs"), "{rendered}");
    assert!(rendered.contains("lib.rs"), "{rendered}");
    assert!(
        rendered.contains("src"),
        "breadcrumb should show current folder"
    );
    click(&mut rt, "files-up");
    assert_eq!(rt.state.files.current_path, "");
    assert_eq!(rt.state.files.entries.len(), 5);

    for (key, apply) in [
        (
            "files-loading",
            (|s: &mut State| s.files.loading = true) as fn(&mut State),
        ),
        ("files-error", |s: &mut State| {
            s.files.error = Some("gateway refused".to_owned())
        }),
        ("files-empty", |s: &mut State| s.files.entries.clear()),
    ] {
        let mut state = State::demo_scene("demo");
        state.open_files_tab();
        apply(&mut state);
        let rt = runtime(state, true);
        assert!(rt.find(key).is_some(), "missing `{key}` state");
    }
}

#[test]
fn file_preview_renders_lines_highlights_and_copies_content_and_path() {
    let mut state = State::demo_scene("demo");
    state.open_files_tab();
    state.open_workspace_child_dir("src");
    let mut rt = runtime(state, true);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.frame(1.0 / 60.0);

    // Clicking a file in the tree opens its read-only preview tab.
    click(&mut rt, "files-entry-1");
    assert!(rt.state.files.previews.len() == 1);
    assert!(matches!(
        &rt.state.files.previews[0].status,
        crate::state::FilePreviewStatus::Ready(file) if file.language == "rust"
    ));
    for key in [
        "right-sidebar-file-preview",
        "file-preview-title",
        "file-preview-path",
        "file-preview-meta",
        "file-preview-copy-content",
        "file-preview-copy-path",
        "file-preview-close",
        "file-preview-code",
        "file-preview-line-1",
        "file-preview-line-number-1",
        "file-preview-line-code-1",
        "file-preview-line-4",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("fn main()"), "{rendered}");
    assert!(rendered.contains("Hello from Hermes Rune"), "{rendered}");
    assert!(rendered.contains("READ-ONLY"), "{rendered}");
    assert!(rendered.contains("RUST"), "{rendered}");

    click(&mut rt, "file-preview-copy-content");
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some(
            "fn main() {\n    let greeting = \"Hello from Hermes Rune\";\n    println!(\"{greeting}\");\n}\n"
        )
    );
    click(&mut rt, "file-preview-copy-path");
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some("/demo/project/src/main.rs")
    );

    // The in-panel Close action closes only the preview tab, leaving the browser open.
    let tabs_before = rt.state.right_sidebar_tabs().len();
    click(&mut rt, "file-preview-close");
    assert_eq!(rt.state.right_sidebar_tabs().len(), tabs_before - 1);
    assert!(rt.state.files.previews.is_empty());
    assert!(rt.find("files-list").is_some());
}

#[test]
fn file_preview_binary_large_and_error_states_are_explicit() {
    let mut binary = State::demo_scene("demo");
    binary.open_files_tab();
    binary.open_workspace_file_preview("assets/logo.png");
    let rt = runtime(binary, true);
    assert!(rt.find("file-preview-binary").is_some());
    assert!(rt.find("file-preview-code").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Binary file"), "{rendered}");
    assert!(rendered.contains("image/png"), "{rendered}");

    let mut large = State::demo_scene("demo");
    large.open_files_tab();
    large.open_workspace_file_preview("large.log");
    let rt = runtime(large, true);
    assert!(rt.find("file-preview-truncated").is_some());
    assert!(rt.find("file-preview-line-1").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("too large"), "{rendered}");
    assert!(rendered.contains("showing the first"), "{rendered}");

    let mut error = State::demo_scene("demo");
    error.open_files_tab();
    error.open_workspace_file_preview("missing.txt");
    let mut rt = runtime(error, true);
    assert!(rt.find("file-preview-error").is_some());
    assert!(rt.find("file-preview-retry").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("not found"), "{rendered}");
    click(&mut rt, "file-preview-retry");
    assert!(rt.find("file-preview-error").is_some());
    assert!(matches!(
        &rt.state.files.previews[0].status,
        crate::state::FilePreviewStatus::Error(_)
    ));
}

#[test]
fn server_request_card_renders_and_submits_from_the_ui() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.pending_server_request = Some(PendingServerRequest::new(
        json!("plugin-1"),
        "plugin.request".to_owned(),
        &json!({
            "session_id": "demo-runtime",
            "plugin": "weather",
            "name": "forecast",
            "payload": {"city": "Gdansk"}
        }),
    ));
    state.server_request_draft = rune::TextEdit::new(r#"{"temperature":21}"#);
    let mut rt = runtime(state, true);
    for key in [
        "server-request-card",
        "server-request-method",
        "server-request-prompt",
        "server-request-detail",
        "server-request-input",
        "server-request-submit",
        "server-request-skip",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("weather"))
        }),
        "plugin card should name the requesting plugin"
    );
    click(&mut rt, "server-request-submit");
    assert!(rt.state.pending_server_request.is_none());
    assert!(rt.find("server-request-card").is_none());
    assert!(rt.state.server_request_draft.text.is_empty());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Demo: answered server request `plugin.request`")
    );
}

#[test]
fn secret_server_request_draft_is_masked_and_cleared_after_submit() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.pending_server_request = Some(PendingServerRequest::new(
        json!("secret-ui"),
        "secret".to_owned(),
        &json!({
            "session_id": "demo-runtime",
            "env_var": "API_KEY",
            "prompt": "Paste your API key"
        }),
    ));
    state.server_request_draft = rune::TextEdit::new("ui-secret-value").secure();
    let mut rt = runtime(state, true);
    assert!(rt.find("server-request-input").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Paste your API key"), "{rendered}");
    assert!(
        !rendered.contains("ui-secret-value"),
        "secure draft leaked into UI text: {rendered}"
    );
    click(&mut rt, "server-request-submit");
    assert!(rt.state.pending_server_request.is_none());
    assert!(rt.state.server_request_draft.text.is_empty());
    assert!(!rt.state.server_request_draft.is_secure());
}

#[test]
fn clarify_draft_is_cleared_after_answering_from_the_ui() {
    let mut state = State::demo_scene("clarify");
    let key = state
        .pending_clarify
        .as_ref()
        .expect("clarify prompt")
        .draft_key("demo-clarify");
    state.clarify_draft_mut(&key).insert("typed answer");
    let mut rt = runtime(state, true);
    assert!(rt.state.clarify_draft(&key).is_some());
    click(&mut rt, "clarify-submit");
    assert!(rt.state.pending_clarify.is_none());
    assert!(rt.state.clarify_draft(&key).is_none());
}

#[test]
fn active_session_row_shows_an_animated_working_spinner() {
    let mut state = State::demo_scene("streaming");
    state.runtime_session = Some("demo-runtime".to_owned());
    // Gateway list rows carry `is_active` for any chat active in the last 300s, and some
    // responses may include a stale `running` flag; neither may keep the spinner alive after
    // the selected turn finishes.
    state.sessions[0].is_active = true;
    state.sessions[0].running = true;
    let mut rt = runtime(state, true);
    assert!(
        rt.find("session-spinner-0").is_some(),
        "selected working session should show its spinner"
    );
    assert!(rt.find("session-spinner-1").is_none());

    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "message.complete",
            Some("demo-runtime"),
            json!({"text": "Done"}),
        ));
        assert!(!state.busy);
        assert!(!state.can_stop);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("session-spinner-0").is_none(),
        "spinner must vanish once the selected turn is done, despite heuristic row flags"
    );

    let idle = runtime(State::demo_scene("demo"), true);
    assert!(idle.find("session-spinner-0").is_none());

    // Recent-activity flags on background rows are not live turns either.
    let mut state = State::demo_scene("empty");
    state.sessions[1].is_active = true;
    state.sessions[1].running = true;
    let rt = runtime(state, true);
    assert!(rt.find("session-spinner-0").is_none());
    assert!(rt.find("session-spinner-1").is_none());
}

#[test]
fn left_sidebar_resizes_by_dragging_its_divider() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    let rect_of = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    };
    assert!(rt.find("sidebar-resize-handle").is_some());
    assert!(rt.find_by_role("separator", "Resize sidebar").is_ok());
    assert_eq!(rt.state.sidebar_width(), 272.0);
    assert!((rect_of(&rt, "sidebar-shell")[2] - 272.0).abs() < 0.5);
    assert!((rect_of(&rt, "main")[0] - 272.0).abs() < 0.5);

    let handle = rect_of(&rt, "sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_move(hx, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.cursor(), Cursor::ResizeColumn);

    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx + 120.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx + 120.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.sidebar_width(), 392.0);
    assert!((rect_of(&rt, "sidebar-shell")[2] - 392.0).abs() < 0.5);
    assert!((rect_of(&rt, "main")[0] - 392.0).abs() < 0.5);

    // Clamp at the minimum and maximum pane widths while dragging.
    let handle = rect_of(&rt, "sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx - 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx - 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.sidebar_width(), crate::state::SIDEBAR_MIN_WIDTH);
    assert!((rect_of(&rt, "sidebar-shell")[2] - crate::state::SIDEBAR_MIN_WIDTH).abs() < 0.5);

    let handle = rect_of(&rt, "sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx + 2_000.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx + 2_000.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.sidebar_width(), crate::state::SIDEBAR_MAX_WIDTH);
    assert!((rect_of(&rt, "sidebar-shell")[2] - crate::state::SIDEBAR_MAX_WIDTH).abs() < 0.5);
    assert!((rect_of(&rt, "main")[0] - crate::state::SIDEBAR_MAX_WIDTH).abs() < 0.5);
}

#[test]
fn messaging_sessions_show_their_origin_platform_icon_beside_metadata() {
    let mut state = State::demo_scene("demo");
    state.sessions[0].source = "desktop".to_owned();
    state.sessions[1].source = "discord".to_owned();
    state.sessions[2].source = "cron".to_owned();
    let rt = runtime(state, true);
    assert!(
        rt.find("session-source-badge-1").is_some(),
        "Discord sessions should show the Discord brand badge"
    );
    assert!(
        rt.find("session-source-badge-0").is_none(),
        "desktop sessions stay unbadged"
    );
    assert!(
        rt.find("session-source-badge-2").is_none(),
        "cron sessions stay unbadged"
    );
    assert!(
        rt.find_by_role("img", "Discord").is_ok(),
        "the origin badge should carry an accessible platform label"
    );
    let card = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("session-card-1"))
        .expect("session card")
        .rect;
    let badge = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("session-source-badge-1"))
        .expect("source badge")
        .rect;
    assert!(
        badge[0] >= card[0] && badge[1] >= card[1] && badge[0] + badge[2] <= card[0] + card[2],
        "source badge should sit inside its session row: badge={badge:?} card={card:?}"
    );
}

#[test]
fn new_chat_clears_the_transcript_and_shows_the_welcome_state() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("welcome").is_none());
    click(&mut rt, "new-chat");
    assert!(rt.state.selected.is_none());
    assert!(rt.state.timeline.is_empty());
    assert!(rt.find("welcome").is_some());
}

#[test]
fn connecting_view_shows_a_spinner_instead_of_the_chat() {
    let mut state = State::demo_scene("empty");
    state.phase = crate::state::Phase::Connecting;
    state.host = "Connecting…".to_owned();
    let rt = runtime(state, true);
    assert!(rt.find("connecting-view").is_some());
    assert!(rt.find("connecting-spinner").is_some());
    let label = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("connecting-label"))
        .and_then(|element| element.text);
    assert_eq!(label.as_deref(), Some("Connecting"));
    assert!(rt.find("chat-header").is_none());
    assert!(rt.find("composer").is_none());
    assert!(rt.find("welcome").is_none());

    // Once the socket is Ready, keep the Connecting view while the first session list is
    // fetched and auto-selected, rather than flashing the empty-chat welcome screen.
    let mut state = State::demo_scene("empty");
    state.phase = crate::state::Phase::Ready;
    state.loading_initial_chat = true;
    let rt = runtime(state, true);
    assert!(rt.find("connecting-view").is_some());
    assert!(rt.find("welcome").is_none());
    assert!(rt.find("composer").is_none());
    assert!(rt.find("chat-header").is_none());
}

#[test]
fn disconnected_scene_offers_retry_without_starting_network_from_a_demo_scene() {
    let mut rt = runtime(State::demo_scene("disconnected"), false);
    assert!(rt.find("error-banner").is_some());
    assert!(rt.find("disconnected-view").is_some());
    assert!(rt.find("composer").is_none());
    let retry = rt.find("retry-connect");
    assert!(retry.is_some(), "sidebar retry button must be present");
    click(&mut rt, "retry-connect");
    // Demo scenes never dial, so the disconnected banner remains.
    assert!(rt.find("error-banner").is_some());
    assert!(rt.state.demo);
}

#[test]
fn model_picker_opens_from_the_pill_and_switches_the_session_model() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("model-pill").is_some());
    assert!(rt.find("model-picker").is_none());
    click(&mut rt, "model-pill");
    assert!(rt.find("model-picker").is_some());
    assert!(rt.find("model-search").is_some());
    assert!(rt.find("model-option-0-0").is_some());
    assert!(rt.find("model-option-1-0").is_some());

    click(&mut rt, "model-option-1-0");
    assert!(!rt.state.model_picker_open);
    let shown = rt.state.displayed_model().expect("a model is shown");
    assert_eq!(shown.provider, "opencode-go");
    assert_eq!(shown.model, "deepseek-v4-flash");
}

#[test]
fn model_picker_pops_above_the_composer_and_toggles_from_the_pill() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    let (_, shell_y) = rt.find("composer-shell").expect("composer shell");
    assert!(shell_y > 600.0);
    click(&mut rt, "model-pill");
    let (_, picker_y) = rt.find("model-picker").expect("model popup");
    assert!(
        picker_y < shell_y,
        "the model popup should float above the composer, picker_y={picker_y} shell_y={shell_y}"
    );
    assert!(rt.find("model-refresh").is_some());
    assert!(rt.find("model-recent-group").is_some());
    click(&mut rt, "model-pill");
    assert!(rt.find("model-picker").is_none());
}

#[test]
fn clicking_outside_the_model_popup_dismisses_it() {
    let mut rt = runtime(State::demo_scene("models"), true);
    assert!(rt.find("model-picker").is_some());
    click(&mut rt, "composer");
    assert!(!rt.state.model_picker_open);
    assert!(rt.find("model-picker").is_none());
}

#[test]
fn model_options_combo_in_the_composer_edits_thinking_fast_and_effort() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    assert!(rt.find("composer-controls").is_some());
    assert!(rt.find("options-pill").is_some());
    assert!(rt.find("model-options-popup").is_none());

    click(&mut rt, "options-pill");
    for key in [
        "model-options-popup",
        "option-thinking",
        "option-fast",
        "model-option-effort-minimal",
        "model-option-effort-xhigh",
        "model-option-effort-ultra",
    ] {
        assert!(rt.find(key).is_some(), "missing options control `{key}`");
    }

    click(&mut rt, "model-option-effort-high");
    assert_eq!(rt.state.reasoning_effort, "high");
    assert!(rt.state.model_options_open, "options stay open");

    click(&mut rt, "option-fast");
    assert!(rt.state.fast_mode);
    assert_eq!(rt.state.service_tier, "priority");

    click(&mut rt, "option-thinking");
    assert_eq!(rt.state.reasoning_effort, "none");
    click(&mut rt, "option-thinking");
    assert_eq!(rt.state.reasoning_effort, "medium");

    let (_, shell_y) = rt.find("composer-shell").expect("composer shell");
    let (_, popup_y) = rt.find("model-options-popup").expect("options popup");
    assert!(
        popup_y < shell_y,
        "the options popup should float above the composer, popup_y={popup_y} shell_y={shell_y}"
    );
}

#[test]
fn options_combo_updates_when_the_chosen_model_changes() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    // Pick DeepSeek V4 Flash: it declares only low/medium/high efforts.
    click(&mut rt, "model-pill");
    click(&mut rt, "model-option-1-0");
    assert_eq!(
        rt.state.displayed_model().map(|choice| choice.model),
        Some("deepseek-v4-flash".to_owned())
    );
    click(&mut rt, "options-pill");
    assert!(rt.find("model-options-popup").is_some());
    assert!(rt.find("option-thinking").is_some());
    assert!(rt.find("option-fast").is_some());
    assert!(rt.find("model-option-effort-low").is_some());
    assert!(rt.find("model-option-effort-minimal").is_none());
    assert!(rt.find("model-option-effort-ultra").is_none());

    // Dismiss the options popup, then pick a model whose capabilities report no options.
    click(&mut rt, "composer");
    assert!(!rt.state.model_options_open);
    click(&mut rt, "model-pill");
    rt.update(|state, tx| {
        state.model_search = rune::TextEdit::new("qwen");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "model-option-1-1");
    assert_eq!(
        rt.state.displayed_model().map(|choice| choice.model),
        Some("qwen3-coder".to_owned())
    );
    assert!(!rt.state.displayed_model_has_options());
    click(&mut rt, "options-pill");
    assert!(
        !rt.state.model_options_open,
        "an options-less model cannot open the popup"
    );
    assert!(rt.find("model-options-popup").is_none());
}

#[test]
fn dismissing_the_model_options_popup_keeps_the_chat_usable() {
    let mut rt = runtime(State::demo_scene("model-options"), true);
    assert!(rt.find("model-options-popup").is_some());
    click(&mut rt, "composer");
    assert!(!rt.state.model_options_open);
    assert!(rt.find("model-options-popup").is_none());
    assert!(rt.find("composer").is_some());
    assert!(!rt.state.model_picker_open);
}

#[test]
fn clicking_a_recent_model_switches_and_promotes_it() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    click(&mut rt, "model-pill");
    click(&mut rt, "model-recent-1");
    assert!(!rt.state.model_picker_open);
    assert_eq!(rt.state.recent_models[0].model, "deepseek-v4-flash");
    assert_eq!(
        rt.state.pending_model.as_ref().map(|c| c.model.as_str()),
        Some("deepseek-v4-flash")
    );
}

#[test]
fn model_search_filters_providers_and_models() {
    let mut state = State::demo_scene("models");
    state.model_search = rune::TextEdit::new("qwen");
    let rt = runtime(state, true);
    assert!(rt.find("model-picker").is_some());
    assert!(rt.find("model-option-1-1").is_some());
    assert!(rt.find("model-option-0-0").is_none());
}

#[test]
fn choosing_a_model_for_a_new_chat_sets_the_pending_model() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    click(&mut rt, "model-pill");
    click(&mut rt, "model-option-0-1");
    assert!(!rt.state.model_picker_open);
    assert_eq!(
        rt.state
            .pending_model
            .as_ref()
            .map(|choice| choice.model.as_str()),
        Some("claude-opus-4.1")
    );
    assert_eq!(
        rt.state.displayed_model().map(|choice| choice.model),
        Some("claude-opus-4.1".to_owned())
    );
}

#[test]
fn markdown_image_syntax_renders_inline_image_from_url() {
    let url = "https://inv.lab.dom.wysota.org/uploads/assets/Asset-image28-FMfFPzCCVW.png";
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": format!("![GL.iNet Slate 7 (GL-BE3600)]({url})")}),
    ));
    state
        .media
        .preload_fixture(url, include_bytes!("../../../fixtures/demo-cat.png"));
    let entry_id = state.timeline.entries()[0].id.clone();
    let rt = runtime(state, true);
    assert!(
        rt.find(&format!("entry-0-{entry_id}-b0-media-image"))
            .is_some(),
        "markdown image block should render an image card"
    );
    assert!(
        rt.find(&format!("entry-0-{entry_id}-b0-img")).is_some(),
        "decoded image element missing"
    );
    assert!(
        rt.find(&format!("entry-0-{entry_id}-b0-download"))
            .is_some(),
        "image download button missing"
    );
}

#[test]
fn media_scene_preloads_the_image_and_sync_marks_unknown_images_loading() {
    let state = State::demo_scene("media");
    let image_key = format!("entry-1-{}-b0-media-image", state.timeline.entries()[1].id);
    let rt = runtime(state, true);
    assert!(rt.find(&image_key).is_some(), "inline image card missing");
    assert!(
        rt.find(&format!(
            "entry-1-{}-b0-img",
            rt.state.timeline.entries()[1].id
        ))
        .is_some(),
        "decoded image element missing"
    );
    assert!(
        rt.find(&format!(
            "entry-1-{}-b0-download",
            rt.state.timeline.entries()[1].id
        ))
        .is_some(),
        "on-hover image download button missing"
    );

    let mut live = State::new(Endpoint::default(), None);
    live.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": "MEDIA:/tmp/not-yet-loaded.png\n\nCaption"}),
    ));
    live.sync_media();
    assert!(live.media.contains("/tmp/not-yet-loaded.png"));
}

#[test]
fn media_memos_update_when_async_decode_finishes() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": "MEDIA:/tmp/memo-decode.png"}),
    ));
    let entry_id = state.timeline.entries()[0].id.clone();
    let image_key = format!("entry-0-{entry_id}-b0-img");
    let image_card_key = format!("entry-0-{entry_id}-b0-media-image");
    let placeholder_key = format!("entry-0-{entry_id}-b0-media-placeholder");
    let mut rt = runtime(state, true);
    assert!(
        rt.find(&placeholder_key).is_some(),
        "missing media entry starts as a placeholder"
    );

    rt.update(|state, tx| {
        state.media.insert_ready(
            "/tmp/memo-decode.png",
            include_bytes!("../../../fixtures/demo-cat.png").as_slice(),
        );
        tx.instant();
    });
    rt.frame(1.0 / 60.0);

    if let Some(crate::media::MediaEntry {
        status: crate::media::MediaStatus::Ready(image),
    }) = rt.state.media.get("/tmp/memo-decode.png")
    {
        let _ = image.wait();
    }
    // A decode wake only repaints/commits; it does not mutate media_generation. The memo must
    // still rebuild from the decoded-state fingerprint.
    rt.update(|_, tx| tx.instant());
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&image_card_key).is_some(),
        "decoded image card should replace the placeholder"
    );
    assert!(rt.find(&image_key).is_some());
}

#[test]
fn long_unbroken_user_text_wraps_inside_the_bubble() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    let token = format!(
        "@url:http://localhost:1/?state={}&iss=https://accounts.google.com&scope=email%20https://example.com/{}",
        "A".repeat(180),
        "B".repeat(220)
    );
    let id = state.timeline.add_user_message(&token, None);
    let rt = runtime(state, true);
    let elements = rt.elements();
    let bubble = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(&format!("entry-0-{id}-bubble")))
        .expect("user bubble");
    let body = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(&format!("entry-0-{id}-text")))
        .expect("user text");
    assert!(
        bubble.rect[2] <= 640.5,
        "long user bubble should stay within its max width, got {:?}",
        bubble.rect
    );
    assert!(
        body.rect[0] >= bubble.rect[0]
            && body.rect[0] + body.rect[2] <= bubble.rect[0] + bubble.rect[2] + 0.5,
        "long user text should stay inside the bubble: body={:?} bubble={:?}",
        body.rect,
        bubble.rect
    );
    assert!(
        body.rect[3] > 40.0,
        "unbroken user text should wrap over multiple lines, height={}",
        body.rect[3]
    );
}

#[test]
fn chat_image_click_opens_full_size_overlay_and_closes() {
    let mut rt = runtime(State::demo_scene("media"), true);
    let entry_id = rt.state.timeline.entries()[1].id.clone();
    let image_key = format!("entry-1-{entry_id}-b0-img");
    let inline_before = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&image_key))
        .expect("inline image")
        .rect;
    assert!((inline_before[2] - 520.0).abs() < 0.5);

    click(&mut rt, &image_key);
    assert!(rt.state.image_viewer.is_some());
    assert!(
        rt.find_by_role("dialog", "Image preview cat.jpg").is_ok(),
        "image lightbox dialog missing"
    );
    let first_open = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("image-viewer-picture"))
        .expect("full-size image picture")
        .rect;
    assert!(
        first_open[2] > inline_before[2] + 1.0 && first_open[2] < 639.0,
        "opening should zoom out from the inline image toward its full size, got {first_open:?}"
    );
    for _ in 0..240 {
        rt.frame(1.0 / 120.0);
        let Some(picture) = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("image-viewer-picture"))
        else {
            break;
        };
        if (picture.rect[2] - 640.0).abs() < 0.05 && (picture.rect[3] - 400.0).abs() < 0.05 {
            break;
        }
    }
    let picture = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("image-viewer-picture"))
        .expect("full-size image picture");
    assert!(
        (picture.rect[2] - 640.0).abs() < 0.5 && (picture.rect[3] - 400.0).abs() < 0.5,
        "chat image should open at its full 640×400 size, got {:?}",
        picture.rect
    );
    assert!((picture.rect[0] + picture.rect[2] * 0.5 - 620.0).abs() < 1.5);
    assert!((picture.rect[1] + picture.rect[3] * 0.5 - 400.0).abs() < 1.5);
    let close = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("image-viewer-close"))
        .expect("close button");
    assert!(
        close.rect[0] > 1100.0 && close.rect[1] < 80.0,
        "close button should sit at the overlay's top right, got {:?}",
        close.rect
    );

    click(&mut rt, "image-viewer-close");
    assert!(rt.state.image_viewer.is_none());
    assert!(rt.find("image-viewer").is_none());
    let first_return = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&image_key))
        .expect("inline image returning")
        .rect;
    assert!(
        first_return[2] > inline_before[2] + 1.0 && first_return[2] < 639.0,
        "closing should zoom the overlay image back toward the chat slot, got {first_return:?}"
    );
    let mut returned = first_return;
    for _ in 0..240 {
        rt.frame(1.0 / 120.0);
        let Some(el) = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&image_key))
        else {
            break;
        };
        returned = el.rect;
        if (0..4).all(|axis| (returned[axis] - inline_before[axis]).abs() < 0.5) {
            break;
        }
    }
    assert!(
        (0..4).all(|axis| (returned[axis] - inline_before[axis]).abs() < 0.5),
        "closing should land on the inline image rect {inline_before:?}, got {returned:?}"
    );

    click(&mut rt, &image_key);
    assert!(rt.find("image-viewer").is_some());
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.image_viewer.is_none());
    assert!(rt.find("image-viewer").is_none());
    for _ in 0..120 {
        rt.frame(1.0 / 120.0);
    }

    click(&mut rt, &image_key);
    assert!(rt.find("image-viewer").is_some());
    rt.pointer_down(5.0, 5.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(5.0, 5.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.image_viewer.is_none());
}

#[test]
fn large_chat_image_scales_down_to_fit_the_window() {
    let state = State::demo_scene("media");
    let mut rt = Runtime::new(
        state,
        view,
        (500.0, 800.0),
        Env {
            scale: 1.0,
            system_dark: true,
        },
    );
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    // The narrow chat column clips the inline card, so click its visible portion.
    rt.pointer_down(400.0, 200.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(400.0, 200.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.image_viewer.is_some());
    // Let the zoom-in flight land before checking the fitted geometry.
    for _ in 0..120 {
        rt.frame(1.0 / 120.0);
    }
    let picture = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("image-viewer-picture"))
        .expect("fitted image picture");
    assert!(
        picture.rect[2] <= 444.5 && picture.rect[3] <= 744.5,
        "image should fit inside the padded window, got {:?}",
        picture.rect
    );
    assert!(
        picture.rect[2] < 640.0,
        "oversized image should scale down, got {:?}",
        picture.rect
    );
    assert!(
        (picture.rect[2] / picture.rect[3] - 1.6).abs() < 0.02,
        "scaled image should preserve aspect ratio, got {:?}",
        picture.rect
    );
    assert!(picture.rect[0] >= 0.0 && picture.rect[1] >= 0.0);
    assert!(picture.rect[0] + picture.rect[2] <= 500.5);
    assert!(picture.rect[1] + picture.rect[3] <= 800.5);
}

#[test]
fn chat_image_download_button_saves_the_original_bytes() {
    let mut rt = runtime(State::demo_scene("media"), true);
    let entry_id = rt.state.timeline.entries()[1].id.clone();
    let image_key = format!("entry-1-{entry_id}-b0-img");
    let download_key = format!("entry-1-{entry_id}-b0-download");
    let (image_x, image_y) = rt.find(&image_key).expect("decoded chat image");
    rt.pointer_move(image_x, image_y);
    rt.frame(1.0 / 60.0);
    let (button_x, button_y) = rt.find(&download_key).expect("download button");
    rt.pointer_down(button_x, button_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(button_x, button_y);
    rt.frame(1.0 / 60.0);

    let path = std::env::temp_dir().join(format!(
        "hermes-rune-download-test-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    rt.resolve_file_dialog(Some(path.clone()))
        .expect("resolve save dialog");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        std::fs::read(&path).expect("downloaded image exists"),
        include_bytes!("../../../fixtures/demo-cat.png")
    );
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Image saved to")
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn chat_message_bubble_text_is_selectable_across_blocks_and_copyable() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state
        .timeline
        .add_user_message("Copy this user sentence", None);
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": "First selectable paragraph.\n\nSecond selectable paragraph."}),
    ));
    let mut rt = runtime(state, true);
    let elements = rt.elements();
    let text_rect = |needle: &str| {
        elements
            .iter()
            .find(|element| {
                element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains(needle))
            })
            .map(|element| element.rect)
            .unwrap_or_else(|| panic!("missing text containing {needle:?}"))
    };
    let user = text_rect("Copy this user sentence");
    let ux0 = user[0] + 2.0;
    let ux1 = user[0] + user[2] - 2.0;
    let uy = user[1] + user[3] * 0.5;
    rt.pointer_move(ux0, uy);
    rt.pointer_down(ux0, uy);
    rt.pointer_move(ux1, uy);
    rt.pointer_up(ux1, uy);
    rt.frame(1.0 / 60.0);
    let selected_user = rt
        .selected_text()
        .expect("dragging a user bubble should select its text");
    assert!(selected_user.contains("Copy this user sentence"));
    rt.take_copy_request();
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.take_copy_request().as_deref(),
        Some(selected_user.as_str())
    );

    let first = text_rect("First selectable paragraph.");
    let second = text_rect("Second selectable paragraph.");
    let fx0 = first[0] + 2.0;
    let fy0 = first[1] + first[3] * 0.5;
    let sx1 = second[0] + second[2] - 2.0;
    let sy1 = second[1] + second[3] * 0.5;
    rt.pointer_move(fx0, fy0);
    rt.pointer_down(fx0, fy0);
    rt.pointer_move(sx1, sy1);
    rt.pointer_up(sx1, sy1);
    rt.frame(1.0 / 60.0);
    let selected_assistant = rt
        .selected_text()
        .expect("dragging across assistant paragraphs should select both");
    assert!(selected_assistant.contains("First selectable paragraph."));
    assert!(selected_assistant.contains("Second selectable paragraph."));
    rt.take_copy_request();
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.take_copy_request().as_deref(),
        Some(selected_assistant.as_str())
    );
}

#[test]
fn light_theme_selection_highlight_is_visible_over_white_text() {
    let mut state = State::demo_scene("empty");
    state.appearance = Some(false);
    state.selected = Some("demo-rust".to_owned());
    state
        .timeline
        .add_user_message("Select this light-theme sentence", None);
    let mut rt = runtime(state, false);
    let text = rt
        .elements()
        .into_iter()
        .find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("Select this light-theme sentence"))
        })
        .expect("user text")
        .rect;
    let x0 = text[0] + 2.0;
    let x1 = text[0] + text[2] - 2.0;
    let y = text[1] + text[3] * 0.5;
    rt.pointer_move(x0, y);
    rt.pointer_down(x0, y);
    rt.pointer_move(x1, y);
    rt.pointer_up(x1, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.selected_text().is_some());
    let want = crate::theme::palette(false).selection.premul_srgb(1.0);
    assert!(
        rt.instances.iter().any(|instance| instance
            .fill
            .iter()
            .zip(want)
            .all(|(a, b)| (a - b).abs() < 1e-3)),
        "light-theme selection must paint a visible highlight instead of the default white tint"
    );
}

#[test]
fn chat_urls_and_email_addresses_open_through_the_default_handler() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": "Read https://example.com/docs or write to team@example.com."}),
    ));
    let mut rt = runtime(state, true);
    rt.click_by_role("link", "https://example.com/docs");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.take_url_requests().is_empty(),
        "a link waits for confirmation"
    );
    click(&mut rt, "external-link-open");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.take_url_requests(), ["https://example.com/docs"]);

    rt.click_by_role("link", "team@example.com");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.take_url_requests().is_empty(),
        "an email waits for confirmation"
    );
    click(&mut rt, "external-link-open");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.take_url_requests(), ["mailto:team@example.com"]);
}

#[test]
fn hermes_url_directive_in_user_message_is_a_clickable_url() {
    let url = "http://localhost:1/?state=abc&iss=https://accounts.google.com&scope=email%20https://www.googleapis.com/auth/gmail.readonly";
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state
        .timeline
        .add_user_message(&format!("@url:`{url}`"), None);
    let mut rt = runtime(state, true);
    assert!(
        !rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("@url:"))
        }),
        "the directive prefix should not be shown as raw text"
    );
    assert!(
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains(url))
        }),
        "the URL should be visible in the bubble"
    );
    // localhost is a local target: the link policy blocks it, so nothing opens and the reason shows.
    rt.click_by_role("link", url);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.take_url_requests().is_empty(),
        "a localhost link must not open"
    );
    assert!(rt.state.pending_external_link.is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.starts_with("Link not opened")),
        "the block reason must be visible"
    );
}

#[test]
fn embedded_file_card_has_a_download_button() {
    let dir = std::env::temp_dir().join(format!(
        "hermes-rune-file-download-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let source = dir.join("report.txt");
    std::fs::write(&source, b"quarterly report\n").expect("source file");
    let destination = dir.join("downloaded-report.txt");

    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": format!("MEDIA:{}\n\nAttached report.", source.display())}),
    ));
    let entry_id = state.timeline.entries()[0].id.clone();
    let file_key = format!("entry-0-{entry_id}-b0-media-file");
    let download_key = format!("entry-0-{entry_id}-b0-download");
    let mut rt = runtime(state, true);
    assert!(rt.find(&file_key).is_some(), "file media card missing");
    assert!(
        rt.find(&download_key).is_some(),
        "file download button missing"
    );
    click(&mut rt, &download_key);
    rt.resolve_file_dialog(Some(destination.clone()))
        .expect("save dialog resolves");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        std::fs::read(&destination).expect("saved file exists"),
        b"quarterly report\n"
    );
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("File saved to")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sent_image_attachment_renders_a_decoded_preview_in_the_user_bubble() {
    let mut state = State::demo_scene("empty");
    state.add_attachment_bytes(
        "cat.png".to_owned(),
        include_bytes!("../../../fixtures/demo-cat.png").to_vec(),
    );
    let mut rt = runtime(state, true);
    click(&mut rt, "send");
    let entry = rt.state.timeline.entries()[0].clone();
    let preview_key = entry.attachment_previews[0].clone();
    rt.update(|state, tx| {
        if let Some(crate::media::MediaEntry {
            status: crate::media::MediaStatus::Ready(image),
        }) = state.media.get(&preview_key)
        {
            let _ = image.wait();
        }
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let image_key = format!("entry-0-{}-attachment-0-img", entry.id);
    assert!(
        rt.find(&image_key).is_some(),
        "decoded image preview should replace the filename-only chip"
    );
    let image = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(image_key.as_str()))
        .expect("image preview element");
    assert_eq!(
        image.label.as_deref(),
        Some("Open attached image cat.png full size")
    );
}

#[test]
fn screenshot_menu_fake_capture_attaches_preview_and_cancel_leaves_no_residue() {
    use crate::state::{ScreenshotMode, ScreenshotOutcome};

    let mut state = State::demo_scene("empty");
    state.set_screenshot_capturer(|mode| match mode {
        ScreenshotMode::Window | ScreenshotMode::Area(_) => ScreenshotOutcome::Captured {
            png: include_bytes!("../../../fixtures/demo-cat.png").to_vec(),
            width: 120,
            height: 80,
        },
    });
    let mut rt = runtime(state, true);
    assert!(rt.find("attach-screenshot").is_some());
    click(&mut rt, "attach-screenshot");
    for key in [
        "screenshot-menu",
        "screenshot-menu-title",
        "screenshot-menu-hint",
        "screenshot-capture-window",
        "screenshot-capture-area",
        "screenshot-menu-choose-file",
        "screenshot-menu-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "screenshot-capture-window");
    assert!(rt.find("screenshot-menu").is_none());
    assert_eq!(rt.state.attachments.len(), 1);
    let attachment = &rt.state.attachments[0];
    assert_eq!(attachment.kind, crate::state::AttachmentKind::Image);
    assert!(attachment.name.starts_with("screenshot-"));
    assert!(attachment.name.ends_with(".png"));
    assert!(attachment.bytes.is_some() && !attachment.loading);
    let preview_key = attachment.preview_key();
    assert!(rt.state.media_entry(&preview_key).is_some());
    for key in ["attachment-1", "attachment-1-preview", "screenshot-notice"] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("ready to send"), "{rendered}");
    assert!(rendered.contains("120×80"), "{rendered}");

    click(&mut rt, "attachment-remove-1");
    assert!(rt.state.attachments.is_empty());
    assert!(rt.state.media_entry(&preview_key).is_none());

    rt.update(|s, tx| {
        s.set_screenshot_capturer(|_| ScreenshotOutcome::Cancelled);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "attach-screenshot");
    click(&mut rt, "screenshot-capture-window");
    assert!(rt.state.attachments.is_empty());
    assert!(rt.state.screenshot_error.is_none());
    assert!(
        rt.state
            .screenshot_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("cancelled"))
    );
    assert!(rt.find("screenshot-notice").is_some());

    // Busy state is explicit and can be cancelled without leftovers.
    rt.update(|s, tx| {
        s.screenshot_busy = true;
        s.screenshot_busy_text = "Capturing screenshot…".to_owned();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("screenshot-busy").is_some());
    click(&mut rt, "screenshot-cancel");
    assert!(!rt.state.screenshot_busy);
    assert!(rt.state.attachments.is_empty());
}

#[test]
fn screenshot_permission_errors_offer_file_fallback() {
    use crate::state::ScreenshotOutcome;

    for (outcome, expected) in [
        (
            ScreenshotOutcome::PermissionDenied("screen recording denied".to_owned()),
            "permission denied",
        ),
        (
            ScreenshotOutcome::Unsupported("no capture backend".to_owned()),
            "not supported",
        ),
        (
            ScreenshotOutcome::Failed("renderer lost".to_owned()),
            "renderer lost",
        ),
    ] {
        let mut state = State::demo_scene("empty");
        state.set_screenshot_capturer(move |_| outcome.clone());
        let mut rt = runtime(state, true);
        click(&mut rt, "attach-screenshot");
        click(&mut rt, "screenshot-capture-window");
        assert!(rt.state.attachments.is_empty());
        assert!(rt.find("screenshot-error").is_some());
        assert!(rt.find("screenshot-choose-file").is_some());
        let rendered = rt
            .elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains(expected), "{rendered}");
        assert!(rendered.contains("Choose an image file"), "{rendered}");
        assert!(
            rt.state
                .screenshot_error
                .as_deref()
                .is_some_and(|error| error.contains("Choose an image file"))
        );
        assert!(rt.state.screenshot_offer_file);
    }
}

#[test]
fn screenshot_area_selection_captures_rect_and_cancel_clears_overlay() {
    use crate::state::{ScreenshotMode, ScreenshotOutcome};
    use std::sync::{Arc, Mutex};

    let captured = Arc::new(Mutex::new(Vec::<ScreenshotMode>::new()));
    let captured_for_capturer = captured.clone();
    let mut state = State::demo_scene("empty");
    state.set_screenshot_capturer(move |mode| {
        captured_for_capturer.lock().unwrap().push(mode);
        ScreenshotOutcome::Captured {
            png: include_bytes!("../../../fixtures/demo-cat.png").to_vec(),
            width: 200,
            height: 120,
        }
    });
    let mut rt = runtime(state, true);
    click(&mut rt, "attach-screenshot");
    click(&mut rt, "screenshot-capture-area");
    for key in [
        "screenshot-area-overlay",
        "screenshot-area-hint",
        "screenshot-area-instruction",
        "screenshot-area-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    rt.update(|s, tx| {
        s.update_screenshot_area_selection([20.0, 30.0, 200.0, 120.0]);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("screenshot-area-selection").is_some());
    rt.update(|s, tx| {
        s.complete_screenshot_area_selection([20.0, 30.0, 200.0, 120.0], tx);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("screenshot-area-overlay").is_none());
    assert_eq!(rt.state.attachments.len(), 1);
    assert_eq!(
        captured.lock().unwrap().as_slice(),
        &[ScreenshotMode::Area([20.0, 30.0, 200.0, 120.0])]
    );

    // Cancel via the overlay button leaves attachments untouched and no overlay behind.
    click(&mut rt, "attach-screenshot");
    click(&mut rt, "screenshot-capture-area");
    assert!(rt.find("screenshot-area-overlay").is_some());
    click(&mut rt, "screenshot-area-cancel");
    assert!(rt.find("screenshot-area-overlay").is_none());
    assert_eq!(rt.state.attachments.len(), 1);
    assert!(
        rt.state
            .screenshot_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("cancelled"))
    );

    // A too-small drag cancels instead of capturing an empty rectangle.
    click(&mut rt, "attach-screenshot");
    click(&mut rt, "screenshot-capture-area");
    rt.update(|s, tx| {
        s.complete_screenshot_area_selection([10.0, 10.0, 2.0, 2.0], tx);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("screenshot-area-overlay").is_none());
    assert_eq!(rt.state.attachments.len(), 1);
    assert!(
        rt.state
            .screenshot_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("too small"))
    );
}

#[test]
fn composer_renders_attachment_chips_and_removes_them() {
    let mut state = State::demo_scene("empty");
    state.add_attachment_bytes("notes.txt".to_owned(), b"hello world".to_vec());
    let mut rt = runtime(state, true);
    assert!(rt.find("attach-file").is_some());
    assert!(rt.find("composer-attachments").is_some());
    assert!(rt.find("attachment-1").is_some());
    click(&mut rt, "attachment-remove-1");
    assert!(rt.state.attachments.is_empty());
    assert!(rt.find("attachment-1").is_none());
}

#[test]
fn editing_a_message_shows_the_edit_banner_and_cancel_restores_the_composer() {
    let mut state = State::demo_scene("demo");
    state.begin_edit(0);
    let mut rt = runtime(state, true);
    assert!(rt.find("edit-banner").is_some());
    assert!(rt.find("edit-cancel").is_some());
    click(&mut rt, "edit-cancel");
    assert!(rt.state.editing.is_none());
    assert!(rt.state.draft.text.is_empty());
    assert!(rt.find("edit-banner").is_none());
}

#[test]
fn message_actions_copy_edit_and_regenerate() {
    let rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("copy-entry-0").is_some());
    assert!(rt.find("edit-entry-0").is_some());
    let assistant_index = rt
        .state
        .timeline
        .entries()
        .iter()
        .rposition(|entry| entry.role == hermes_protocol::EntryRole::Assistant)
        .unwrap();
    assert!(
        rt.find(&format!("regenerate-entry-{assistant_index}"))
            .is_some()
    );

    let mut rt = runtime(State::demo_scene("demo"), true);
    click(&mut rt, &format!("regenerate-entry-{assistant_index}"));
    assert_eq!(rt.state.timeline.entries().len(), 2);
    assert_eq!(
        rt.state.timeline.entries()[1].role,
        hermes_protocol::EntryRole::Assistant
    );
}

#[test]
fn busy_composer_offers_queue_steer_and_stop() {
    let mut state = State::demo_scene("streaming");
    state.draft = rune::TextEdit::new("follow up");
    let mut rt = runtime(state, true);
    assert!(rt.find("stop").is_some());
    assert!(rt.find("steer").is_some());
    assert!(rt.find("queue").is_some());
    click(&mut rt, "queue");
    assert!(rt.state.draft.text.is_empty());
    assert!(rt.state.note.as_deref().unwrap_or("").contains("queued"));
}

#[test]
fn sidebar_navigation_stays_active_while_a_turn_is_busy() {
    let mut rt = runtime(State::demo_scene("streaming"), true);
    assert!(rt.state.busy);
    click(&mut rt, "profile-pill");
    assert!(
        rt.find("profile-picker").is_some(),
        "profile picker should open while a turn is active"
    );
    click(&mut rt, "profile-option-1");
    assert_eq!(rt.state.profile, "research");
    assert!(!rt.state.busy);

    let mut rt = runtime(State::demo_scene("streaming"), true);
    assert!(rt.state.busy);
    click(&mut rt, "session-row-1");
    assert_eq!(rt.state.selected.as_deref(), Some("demo-audit"));
    assert!(!rt.state.busy);

    let mut rt = runtime(State::demo_scene("streaming"), true);
    assert!(rt.state.busy);
    click(&mut rt, "new-chat");
    assert!(rt.state.selected.is_none());
    assert!(!rt.state.busy);

    let mut rt = runtime(State::demo_scene("streaming"), true);
    assert!(rt.state.busy);
    click(&mut rt, "settings-button");
    assert!(rt.state.settings_open);
    assert!(rt.find("settings-panel").is_some());
}

#[test]
fn profile_picker_switches_the_active_profile() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("profile-pill").is_some());
    click(&mut rt, "profile-pill");
    assert!(rt.find("profile-picker").is_some());
    assert!(rt.find("profile-option-0").is_some());
    assert!(rt.find("profile-option-1").is_some());
    click(&mut rt, "profile-option-1");
    assert!(!rt.state.profile_picker_open);
    assert_eq!(rt.state.profile, "research");
    assert!(rt.find("profile-picker").is_none());
}

#[test]
fn profile_switch_preserves_transcript_draft_and_queue_without_mixing() {
    let mut state = State::demo_scene("empty");
    state.profile = "default".to_owned();
    state.selected = Some("stored-default".to_owned());
    state.runtime_session = Some("rt-default".to_owned());
    state.draft = rune::TextEdit::new("draft default");
    state.timeline.add_user_message("Default question", None);
    state.queued_admissions.push(QueuedAdmission {
        admission_id: "q-default".to_owned(),
        input_id: "q-default-input".to_owned(),
        text: "Default queued".to_owned(),
        status: "queued".to_owned(),
        execution_generation: Some(1),
        sequence: Some(1),
        controls: Vec::new(),
        steering: false,
        automation: false,
        detached_hold: None,
        display_kind: None,
    });
    let mut rt = runtime(state, true);
    click(&mut rt, "profile-pill");
    click(&mut rt, "profile-option-1");
    assert_eq!(rt.state.profile, "research");
    assert!(rt.state.timeline.is_empty());
    assert_eq!(rt.state.draft.text, "");
    assert!(rt.state.queued_admissions.is_empty());

    rt.state.selected = Some("stored-research".to_owned());
    rt.state.draft = rune::TextEdit::new("draft research");
    rt.state
        .timeline
        .add_user_message("Research question", None);
    rt.state.queued_admissions.push(QueuedAdmission {
        admission_id: "q-research".to_owned(),
        input_id: "q-research-input".to_owned(),
        text: "Research queued".to_owned(),
        status: "queued".to_owned(),
        execution_generation: Some(2),
        sequence: Some(2),
        controls: Vec::new(),
        steering: false,
        automation: false,
        detached_hold: None,
        display_kind: None,
    });

    click(&mut rt, "profile-pill");
    click(&mut rt, "profile-option-0");
    assert_eq!(rt.state.profile, "default");
    assert_eq!(rt.state.draft.text, "draft default");
    assert_eq!(rt.state.selected.as_deref(), Some("stored-default"));
    assert_eq!(rt.state.queued_admissions.len(), 1);
    assert_eq!(rt.state.queued_admissions[0].text, "Default queued");
    assert!(
        rt.state
            .timeline
            .entries()
            .iter()
            .any(|entry| entry.text.contains("Default question"))
    );
    assert!(
        !rt.state
            .timeline
            .entries()
            .iter()
            .any(|entry| entry.text.contains("Research question"))
    );

    click(&mut rt, "profile-pill");
    click(&mut rt, "profile-option-1");
    assert_eq!(rt.state.profile, "research");
    assert_eq!(rt.state.draft.text, "draft research");
    assert_eq!(rt.state.queued_admissions[0].text, "Research queued");
    assert!(
        rt.state
            .timeline
            .entries()
            .iter()
            .any(|entry| entry.text.contains("Research question"))
    );
    assert!(
        !rt.state
            .timeline
            .entries()
            .iter()
            .any(|entry| entry.text.contains("Default question"))
    );
}

#[test]
fn sidebar_search_and_session_actions_are_wired() {
    let mut state = State::demo_scene("demo");
    state.session_search = rune::TextEdit::new("reconnect");
    let rt = runtime(state, true);
    assert!(rt.find("session-search").is_some());
    assert!(rt.find("session-row-0").is_some());
    assert!(rt.find("session-row-1").is_none());

    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("session-actions").is_none());
    assert!(rt.find("session-menu-button-0").is_some());
    click(&mut rt, "session-menu-button-0");
    assert!(rt.find("session-menu-popup").is_some());
    for key in [
        "session-menu-rename",
        "session-menu-branch",
        "session-menu-compact",
        "session-menu-archive",
        "session-menu-delete",
        "session-menu-copy-id",
    ] {
        assert!(rt.find(key).is_some(), "missing session menu item `{key}`");
    }
    click(&mut rt, "session-menu-rename");
    assert!(!rt.state.session_menu_open);
    assert!(rt.find("session-rename-input").is_some());
    click(&mut rt, "session-rename-cancel");
    assert!(!rt.state.rename_open);
    click(&mut rt, "session-menu-button-0");
    click(&mut rt, "session-menu-delete");
    assert!(rt.find("session-delete-panel").is_some());
    assert!(rt.find("session-delete-confirm").is_some());
    assert!(rt.find("session-delete-cancel").is_some());
}

#[test]
fn session_rename_is_inline_in_card_and_delete_confirm_sits_under_selected_row() {
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    }

    let mut rt = runtime(State::demo_scene("demo"), true);
    let card_before = rect(&rt, "session-card-0");
    click(&mut rt, "session-menu-button-0");
    click(&mut rt, "session-menu-rename");
    assert!(rt.state.rename_open);
    let card_renaming = rect(&rt, "session-card-0");
    let input = rect(&rt, "session-rename-input");
    assert!(
        input[0] >= card_renaming[0]
            && input[1] >= card_renaming[1]
            && input[0] + input[2] <= card_renaming[0] + card_renaming[2] + 1.0
            && input[1] + input[3] <= card_renaming[1] + card_renaming[3] + 1.0,
        "rename input should be inside the session card: input={input:?} card={card_renaming:?}"
    );
    assert!(
        input[1] < card_before[1] + card_before[3] + 20.0,
        "rename input should replace the title inside the row, not sit above the session list"
    );
    rt.key(KeyEvent {
        key: Key::Text("Zed".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.rename_draft.text.contains("Zed"),
        "inline rename input should receive focus and typing: {:?}",
        rt.state.rename_draft.text
    );
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.rename_open, "Escape should cancel inline rename");

    click(&mut rt, "session-menu-button-0");
    click(&mut rt, "session-menu-delete");
    rt.settle_all();
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let card = rect(&rt, "session-card-0");
    let panel = rect(&rt, "session-delete-panel");
    let next = rect(&rt, "session-row-1");
    assert!(
        panel[1] >= card[1] + card[3] - 1.0 && panel[1] < next[1],
        "delete confirmation should sit directly under its session item: card={card:?} panel={panel:?} next={next:?}"
    );
    assert!(
        (panel[2] - card[2]).abs() < 1.0,
        "delete confirmation should match the session item width: card={card:?} panel={panel:?}"
    );
}

#[test]
fn guarded_model_confirmation_renders_confirm_and_cancel() {
    let mut state = State::demo_scene("empty");
    state.pending_model_confirmation = Some(crate::state::ModelConfirmation {
        provider: "anthropic".to_owned(),
        provider_label: "Anthropic".to_owned(),
        model: "claude-opus-4.1".to_owned(),
        message: "This switch needs confirmation.".to_owned(),
        token: "tok".to_owned(),
    });
    let mut rt = runtime(state, true);
    assert!(rt.find("model-confirm-card").is_some());
    assert!(rt.find("model-confirm-yes").is_some());
    click(&mut rt, "model-confirm-no");
    assert!(rt.state.pending_model_confirmation.is_none());
    assert!(rt.find("model-confirm-card").is_none());
}

#[test]
fn signin_scene_renders_the_password_form() {
    let rt = runtime(State::demo_scene("signin"), true);
    for key in [
        "signin",
        "signin-card",
        "signin-username",
        "signin-password",
        "signin-submit",
    ] {
        assert!(rt.find(key).is_some(), "missing sign-in control `{key}`");
    }
    // The transcript/composer belong to a connected session and must not be shown.
    assert!(rt.find("composer").is_none());
    assert!(rt.find("send").is_none());
}

#[test]
fn signin_submit_without_runtime_reports_a_preview_error() {
    let mut state = State::demo_scene("signin");
    let form = state.sign_in.as_mut().unwrap();
    form.username = rune::TextEdit::new("alice");
    form.password = rune::TextEdit::new("secret");
    let mut rt = runtime(state, true);
    click(&mut rt, "signin-submit");
    let form = rt.state.sign_in.as_ref().expect("form stays open");
    assert!(
        form.error
            .as_deref()
            .unwrap_or("")
            .contains("static preview"),
        "unexpected error: {:?}",
        form.error
    );
    assert!(rt.find("signin-error").is_some());
}

#[test]
fn signin_oauth_scene_renders_waiting_state_and_cancel() {
    let mut state = State::demo_scene("signin-oauth");
    {
        let form = state.sign_in.as_mut().expect("sign-in form");
        form.oauth_url = Some("https://auth.example.test/authorize?state=abc".to_owned());
        form.submitting = true;
    }
    let mut rt = runtime(state, true);
    for key in [
        "signin-card",
        "signin-oauth",
        "signin-oauth-waiting",
        "signin-oauth-cancel",
        "signin-oauth-url",
    ] {
        assert!(rt.find(key).is_some(), "missing oauth control `{key}`");
    }
    assert!(rt.find("signin-username").is_none());
    assert!(rt.find("signin-password").is_none());
    click(&mut rt, "signin-oauth-cancel");
    let form = rt.state.sign_in.as_ref().expect("form stays open");
    assert!(form.oauth_url.is_none());
    assert!(!form.submitting);
}

#[test]
fn settings_panel_is_full_size_and_exposes_appearance_connection_and_privacy_controls() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("settings-button").is_some());
    assert!(rt.find("settings-panel").is_none());
    click(&mut rt, "settings-button");
    let (panel_x, panel_y) = rt.find("settings-panel").expect("full-size settings panel");
    assert!(
        (panel_x - 620.0).abs() < 1.0 && (panel_y - 400.0).abs() < 1.0,
        "full-size settings panel should fill the 1240x800 window, got center ({panel_x}, {panel_y})"
    );
    let composer = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer"))
        .expect("chat stays mounted behind settings");
    assert!(
        composer.inert,
        "chat should be inert while the full-window settings page covers it"
    );
    assert!(rt.find("settings-sidebar").is_some());
    assert!(rt.find("settings-back-to-app").is_some());
    assert!(rt.find("settings-search").is_some());
    for key in [
        "settings-nav-preferences",
        "settings-nav-connection",
        "settings-nav-models",
        "settings-nav-privacy",
        "settings-theme-system",
        "settings-theme-light",
        "settings-theme-dark",
        "settings-action-preview-separate",
        "settings-action-preview-inline",
        "settings-composer-autopredict-on",
        "settings-composer-autopredict-off",
    ] {
        assert!(rt.find(key).is_some(), "missing settings control `{key}`");
    }
    click(&mut rt, "settings-theme-light");
    assert_eq!(rt.state.appearance, Some(false));
    click(&mut rt, "settings-theme-system");
    assert_eq!(rt.state.appearance, None);
    click(&mut rt, "settings-action-preview-inline");
    assert_eq!(rt.state.tool_action_preview_mode, ToolActionPreview::Inline);
    click(&mut rt, "settings-action-preview-separate");
    assert_eq!(
        rt.state.tool_action_preview_mode,
        ToolActionPreview::Separate
    );

    click(&mut rt, "settings-nav-connection");
    assert_eq!(
        rt.state.settings_section,
        crate::state::SettingsSection::Connection
    );
    assert!(rt.find("settings-refresh-profiles").is_some());
    click(&mut rt, "settings-nav-models");
    assert!(rt.find("settings-clear-model").is_some());
    click(&mut rt, "settings-nav-privacy");
    assert!(rt.find("settings-clear-media").is_some());
    assert!(rt.find("settings-reset-preferences").is_some());

    // Searching narrows the navigation without closing the panel.
    rt.update(|state, tx| {
        state.settings_search = rune::TextEdit::new("cache");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("settings-nav-privacy").is_some());
    assert!(rt.find("settings-nav-connection").is_none());

    click(&mut rt, "settings-nav-privacy");
    click(&mut rt, "settings-back-to-app");
    assert!(!rt.state.settings_open);
    assert!(rt.find("settings-panel").is_none());
    assert!(rt.find("composer").is_some());
    assert_eq!(rt.state.settings_search.text, "");
}

#[test]
fn settings_composer_autopredict_toggles_immediately_and_filters_search() {
    let mut rt = runtime(State::demo_scene("settings"), true);
    assert!(rt.state.composer_autopredict);
    let draft_before = rt.state.draft.text.clone();
    let history_before = rt.state.prompt_history_entries();
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Composer autopredict"), "{rendered}");
    assert!(
        rendered.contains("Show inline ghost-text completions from past prompts and next-message suggestions while typing."),
        "{rendered}"
    );
    click(&mut rt, "settings-composer-autopredict-off");
    assert!(!rt.state.composer_autopredict);
    assert_eq!(rt.state.draft.text, draft_before);
    assert_eq!(rt.state.prompt_history_entries(), history_before);
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Composer autopredict: Off")
    );
    click(&mut rt, "settings-composer-autopredict-on");
    assert!(rt.state.composer_autopredict);
    assert_eq!(rt.state.draft.text, draft_before);
    assert_eq!(rt.state.prompt_history_entries(), history_before);
    assert!(rt.find("settings-panel").is_some());
    rt.update(|state, tx| {
        state.settings_search = rune::TextEdit::new("ghost".to_owned());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("settings-nav-preferences").is_some());
    assert!(rt.find("settings-nav-connection").is_none());
    let light = runtime(State::demo_scene("settings"), false);
    assert!(light.find("settings-composer-autopredict-on").is_some());
    assert!(light.find("settings-composer-autopredict-off").is_some());
}

#[test]
fn settings_model_reasoning_and_fast_controls_are_editable_in_demo() {
    let mut rt = runtime(State::demo_scene("settings"), true);
    click(&mut rt, "settings-nav-models");
    assert!(rt.find("settings-model-toggle").is_some());
    assert!(rt.find("settings-effort-high").is_some());
    assert!(rt.find("settings-fast-on").is_some());

    click(&mut rt, "settings-model-toggle");
    assert!(rt.find("settings-model-panel").is_some());
    assert!(rt.find("settings-model-search").is_some());
    assert!(rt.find("settings-model-option-0-0").is_some());
    assert!(rt.find("settings-model-option-1-1").is_some());
    click(&mut rt, "settings-model-search");
    rt.key(KeyEvent {
        key: Key::Text("qwen".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.settings_model_search.text, "qwen");
    assert!(rt.find("settings-model-option-1-1").is_some());
    assert!(rt.find("settings-model-option-0-0").is_none());
    click(&mut rt, "settings-model-option-1-1");
    let preferred = rt.state.preferred_model.as_ref().expect("model picked");
    assert_eq!(preferred.provider, "opencode-go");
    assert_eq!(preferred.model, "qwen3-coder");
    assert!(rt.find("settings-model-panel").is_none());

    click(&mut rt, "settings-effort-high");
    assert_eq!(rt.state.reasoning_effort, "high");
    click(&mut rt, "settings-fast-on");
    assert!(rt.state.fast_mode);
    assert_eq!(rt.state.service_tier, "priority");
    click(&mut rt, "settings-fast-off");
    assert!(!rt.state.fast_mode);
    assert_eq!(rt.state.service_tier, "normal");

    click(&mut rt, "settings-clear-model");
    assert!(rt.state.preferred_model.is_none());
    assert!(rt.state.reasoning_effort.is_empty());
    assert!(!rt.state.fast_mode);
}

#[test]
fn load_more_button_appears_when_the_remote_reports_more_rows() {
    let mut state = State::demo_scene("demo");
    state.demo = false;
    state.sessions.truncate(1);
    state.sessions_total = 25;
    let rt = runtime(state, true);
    let more = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("load-more-sessions"))
        .expect("load more sessions control");
    let list = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("session-list"))
        .expect("session list");
    assert!(
        more.effective_fill.is_none(),
        "load more should be a text-style action without a button background"
    );
    assert!(
        more.rect[0] + more.rect[2] >= list.rect[0] + list.rect[2] - 16.0,
        "load more should align to the right edge of the session list: more={:?} list={:?}",
        more.rect,
        list.rect
    );
    let label = rt
        .elements()
        .into_iter()
        .find(|element| element.text.as_deref() == Some("Load more sessions"))
        .expect("load more label");
    assert_eq!(label.text_style.expect("load more text style").size, 12.0);

    let mut complete = State::demo_scene("demo");
    complete.demo = false;
    complete.sessions_total = complete.sessions.len() as i64;
    let rt = runtime(complete, true);
    assert!(rt.find("load-more-sessions").is_none());
}

#[test]
fn profile_picker_opens_the_agent_appearance_editor_in_demo() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    click(&mut rt, "profile-pill");
    assert!(rt.find("manage-agents-button").is_some());
    click(&mut rt, "manage-agents-button");
    assert!(rt.state.agents_open);
    assert!(rt.find("agents-panel").is_some());
    assert!(rt.find("agent-row-0").is_some());
    assert!(rt.find("agent-row-1").is_some());
    assert!(rt.find("agent-avatar-preview").is_some());
    assert!(rt.find("agent-title-input").is_some());
    assert!(rt.find("agent-color-blue").is_some());
    assert!(rt.find("agent-color-pink").is_some());
    assert!(rt.find("agent-orb-grid").is_some());
    assert!(rt.find("agent-orb-5").is_some());

    click(&mut rt, "agent-row-1");
    assert_eq!(rt.state.agent_settings_profile.as_deref(), Some("research"));
    click(&mut rt, "agent-color-pink");
    click(&mut rt, "agent-orb-5");
    click(&mut rt, "agent-invert");
    let row = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "research")
        .unwrap();
    assert_eq!(
        row.bot_meta().get("color").and_then(|v| v.as_str()),
        Some("#b0124f")
    );
    assert_eq!(
        row.bot_meta().get("shape").and_then(|v| v.as_str()),
        Some("orb:5:inv")
    );
    assert!(rt.find("agent-artwork-label").is_some());
}

#[test]
fn transcript_scroll_bar_fades_on_hover_without_track_background() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    let bar = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("scroll-bar"))
    };
    let at_rest = bar(&rt).expect("overflowing transcript mounts its scroll bar");
    assert!(
        at_rest.opacity < 0.01,
        "scroll bar should be hidden without hover, opacity={}",
        at_rest.opacity
    );
    assert!(
        at_rest.effective_fill.is_none(),
        "scroll bar track must have no background"
    );

    rt.pointer_move(700.0, 300.0);
    rt.frame(1.0 / 60.0);
    let fading_in = bar(&rt).expect("fading-in scroll bar");
    assert!(
        fading_in.opacity > 0.0 && fading_in.opacity < 0.99,
        "hovering should fade the scroll bar in, opacity={}",
        fading_in.opacity
    );
    assert!(rt.animating, "scroll bar fade-in should animate");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let hovered = bar(&rt).expect("hovered scroll bar");
    assert!(
        hovered.opacity > 0.99,
        "fade-in should settle visible, opacity={}",
        hovered.opacity
    );
    assert!(
        hovered.effective_fill.is_none(),
        "hovered scroll bar track must still have no background"
    );
    let thumb = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("thumb"))
        .expect("scroll bar thumb");
    assert!(thumb.rect[3] > 0.0);

    rt.pointer_leave();
    rt.frame(1.0 / 60.0);
    let fading_out = bar(&rt).expect("fading-out scroll bar");
    assert!(
        fading_out.opacity > 0.0 && fading_out.opacity < 0.99,
        "leaving should fade the scroll bar out, opacity={}",
        fading_out.opacity
    );
    assert!(rt.animating, "scroll bar fade-out should animate");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let hidden = bar(&rt).expect("hidden scroll bar");
    assert!(
        hidden.opacity < 0.01,
        "fade-out should settle hidden, opacity={}",
        hidden.opacity
    );
}

#[test]
fn markdown_tables_render_as_a_grid_of_aligned_cells() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({
            "text": "| Plan | Price |\n|:---|---:|\n| **Basic** | 10 zł |\n| Pro | 20 zł |"
        }),
    ));
    let id = state.timeline.entries()[0].id.clone();
    let rt = runtime(state, true);
    let table_key = format!("entry-0-{id}-b0");
    assert!(rt.find(&table_key).is_some(), "table grid missing");
    assert!(rt.find(&format!("{table_key}-r0c0")).is_some());
    assert!(rt.find(&format!("{table_key}-r2c1")).is_some());
}

#[test]
fn tool_action_groups_start_collapsed_by_default() {
    let state = State::demo_scene("demo");
    let tool_id = state
        .timeline
        .entries()
        .iter()
        .find(|entry| entry.role == hermes_protocol::EntryRole::Tool)
        .expect("demo timeline has a tool action")
        .id
        .clone();
    let group_state_key = format!("{}:{tool_id}", state.transcript_epoch());
    let rt = runtime(state, true);
    assert!(!rt.state.tool_group_expanded(&group_state_key));
    assert!(
        rt.find_by_role(
            "button",
            "Worked for 4m 41s, 1 action. Expand agent actions"
        )
        .is_ok(),
        "group header should expose its duration and start collapsed"
    );
}

#[test]
fn sync_media_fetches_images_referenced_by_tool_actions() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({
            "tool_id":"vision-1",
            "name":"vision_analyze",
            "args":{"image_url":"/tmp/tool-action-image.png","question":"What is this?"}
        }),
    ));
    state.sync_media();
    assert!(state.media.contains("/tmp/tool-action-image.png"));
}

#[test]
fn tool_action_expands_to_show_terminal_command_output_and_exit_code() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"terminal",
            "args":{"command":"curl -sL example.com"}
        }),
    ));
    state.handle_event(GatewayEvent::new(
        "tool.complete",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"terminal",
            "args":{"command":"curl -sL example.com"},
            "result":{
                "stdout":"200 image/jpeg 812476\nJPEG (2308, 2470)",
                "stderr":"warn",
                "exit_code":0
            },
            "is_error":false
        }),
    ));
    state.clear_tool_action_preview();
    let action_key = format!("{}:t1", state.transcript_epoch());
    let mut rt = runtime(state, true);
    assert!(!rt.state.tool_action_expanded(&action_key));
    click(&mut rt, "tool-group-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find_by_role("button", "terminal. Show action details")
            .is_ok(),
        "expandable action should expose its toggle"
    );

    click(&mut rt, "tool-action-toggle-t1");
    assert!(rt.state.tool_action_expanded(&action_key));
    assert!(rt.animating, "expanding an action should animate");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let elements = rt.elements();
    let text_of = |key: &str| {
        elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text.as_deref())
    };
    assert_eq!(
        text_of("tool-group-row-t1-0-output"),
        Some("200 image/jpeg 812476\nJPEG (2308, 2470)")
    );
    assert!(
        elements
            .iter()
            .any(|element| element.text.as_deref() == Some("exit 0"))
    );
    assert!(
        elements
            .iter()
            .any(|element| element.text.as_deref() == Some("warn"))
    );
    assert!(
        rt.find_by_role("button", "terminal. Hide action details")
            .is_ok()
    );
}

#[test]
fn process_completion_is_a_collapsed_notice_with_plain_selectable_output() {
    let url = "https://example.com/literal";
    let content = format!(
        "[IMPORTANT: Background process proc_1 completed normally (exit code 0).\nCommand: verify\nOutput:\n# literal heading\n[not a link]({url})]\n\n[INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user. Do not treat it as user input, and do not reply to any earlier chat message because of it.]"
    );
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.timeline.load_history(&[
        serde_json::from_value(json!({"role":"user","text":"Run verify","row_id":1})).unwrap(),
        serde_json::from_value(json!({
            "role": "user",
            "content": content,
            "display_kind": "process_complete",
            "display_metadata": {"display_text": "Background Process Finished: verify"},
            "row_id": 2
        }))
        .unwrap(),
        serde_json::from_value(json!({"role":"assistant","text":"Verified."})).unwrap(),
    ]);
    let id = state.timeline.entries()[1].id.clone();
    let toggle = format!("process-toggle-{id}");
    let output_key = format!("process-output-{id}");
    let action_key = format!("{}:{id}", state.transcript_epoch());
    let mut rt = runtime(state, true);

    assert!(!rt.state.process_notice_expanded(&action_key));
    assert!(
        rt.find(&toggle).is_some(),
        "the notice exposes its disclosure"
    );
    assert!(rt.find(&output_key).is_none(), "output starts collapsed");
    assert!(rt.find("edit-entry-0").is_none());
    assert!(rt.find("regenerate-entry-2").is_none());
    assert!(
        rt.find_by_role("button", "Background Process Finished: verify. Show output")
            .is_ok()
    );

    click(&mut rt, &toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.process_notice_expanded(&action_key));
    let elements = rt.elements();
    let output = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(output_key.as_str()))
        .and_then(|element| element.text.clone())
        .expect("expanded output");
    assert_eq!(
        output,
        format!("Command: verify\nOutput:\n# literal heading\n[not a link]({url})")
    );
    assert!(!output.contains("INTERNAL NOTIFICATION"));
    assert!(
        elements
            .iter()
            .all(|element| element.role != "link" || element.text.as_deref() != Some(url)),
        "raw process output must not be linkified"
    );
    assert!(
        rt.find_by_role("button", "Background Process Finished: verify. Hide output")
            .is_ok()
    );
}

#[test]
fn tool_action_expands_to_show_image_analysis_preview_and_text() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.media.preload_fixture(
        "/tmp/starship.jpg",
        include_bytes!("../../../fixtures/demo-cat.png"),
    );
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"vision_analyze",
            "args":{"image_url":"/tmp/starship.jpg","question":"What is this?"}
        }),
    ));
    state.handle_event(GatewayEvent::new(
        "tool.complete",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"vision_analyze",
            "args":{"image_url":"/tmp/starship.jpg","question":"What is this?"},
            "result":{"success":true,"analysis":"A rocket lifting off."}
        }),
    ));
    state.clear_tool_action_preview();
    let mut rt = runtime(state, true);
    click(&mut rt, "tool-group-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "tool-action-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.find("tool-group-row-t1-0-image-media-image").is_some());
    assert!(rt.find("tool-group-row-t1-0-image-img").is_some());
    let analysis = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("tool-group-row-t1-0-analysis"))
        .and_then(|element| element.text);
    assert_eq!(analysis.as_deref(), Some("Analysis: A rocket lifting off."));
}

#[test]
fn historical_image_analysis_from_gateway_tool_result_is_shown() {
    // session.history omits most tool result bodies; the REST transcript still carries the
    // vision analysis JSON string. Hydrating it must render the analysis beside the image.
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.timeline.load_history(&[serde_json::from_value(json!({
        "role": "tool",
        "name": "vision_analyze",
        "tool_call_id": "call_vision",
        "args": {"image_url": "/tmp/starship.jpg", "question": "What is this?"},
        "timestamp": 10.0
    }))
    .unwrap()]);
    assert!(
        state
            .timeline
            .apply_tool_results(&[serde_json::from_value(json!({
                "id": 42,
                "role": "tool",
                "tool_name": "vision_analyze",
                "tool_call_id": "call_vision",
                "content": "{\n  \"success\": true,\n  \"analysis\": \"A rocket lifting off.\"\n}",
                "timestamp": 10.0
            }))
            .unwrap(),])
    );
    state.clear_tool_action_preview();
    let mut rt = runtime(state, true);
    click(&mut rt, "tool-group-toggle-history-000");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "tool-action-toggle-history-000");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let analysis = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("tool-group-row-history-000-0-analysis"))
        .and_then(|element| element.text);
    assert_eq!(analysis.as_deref(), Some("Analysis: A rocket lifting off."));
}

#[test]
fn tool_action_groups_collapse_and_expand_with_animation() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({"tool_id":"t1","name":"terminal","context":"Run tests"}),
    ));
    state.handle_event(GatewayEvent::new(
        "tool.complete",
        Some("live-runtime"),
        json!({"tool_id":"t1","summary":"All passed"}),
    ));
    state.clear_tool_action_preview();
    let group_state_key = format!("{}:t1", state.transcript_epoch());
    let toggle_key = "tool-group-toggle-t1";
    let mut rt = runtime(state, true);
    assert!(!rt.state.tool_group_expanded(&group_state_key));

    click(&mut rt, toggle_key);
    assert!(rt.state.tool_group_expanded(&group_state_key));
    assert!(rt.animating, "expanding the group should animate");
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    click(&mut rt, toggle_key);
    assert!(!rt.state.tool_group_expanded(&group_state_key));
    assert!(rt.animating, "collapsing the group should animate");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.find(toggle_key).is_some());
}

#[test]
fn live_reasoning_renders_inside_the_work_group_with_a_quote_line() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.timeline.apply_event_at(
        &GatewayEvent::new(
            "reasoning.delta",
            Some("live-runtime"),
            json!({"text": "First inspect the files.\nSecond check the parser."}),
        ),
        Some(10.0),
    );
    let id = state.timeline.entries()[0].id.clone();
    let action_key = format!("{}:{id}", state.transcript_epoch());
    let group_toggle = format!("tool-group-toggle-{id}");
    let active = format!("tool-group-active-row-{id}");
    let active_toggle = format!("{active}-toggle");
    let mut rt = runtime(state, true);
    let button_label = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.label)
    };
    assert!(rt.find(&group_toggle).is_some());
    assert_eq!(
        button_label(&rt, &active_toggle).as_deref(),
        Some("Thinking. Show thought details")
    );
    assert!(
        rt.find(&format!("{active}-title-sheen")).is_some(),
        "live thought label should use the shimmer sheen"
    );
    let snippet = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
    };
    assert_eq!(
        snippet(&rt, &format!("{active}-snippet")).as_deref(),
        Some("Second check the parser.")
    );
    let collapsed_body = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(&format!("{active}-body-slot")))
        .expect("thought body slot");
    assert!(
        collapsed_body.rect[3] < 0.5,
        "live thought should start collapsed, got {}",
        collapsed_body.rect[3]
    );

    click(&mut rt, &active_toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.thought_expanded(&action_key));
    assert_eq!(
        button_label(&rt, &active_toggle).as_deref(),
        Some("Thinking. Hide thought details")
    );
    let expanded_body = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(&format!("{active}-body-slot")))
        .expect("expanded thought body slot");
    assert!(
        expanded_body.rect[3] > 10.0,
        "expanded live thought should show its body, got {}",
        expanded_body.rect[3]
    );
    assert!(rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("First inspect the files."))
    }));

    click(&mut rt, &active_toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.thought_expanded(&action_key));
    assert_eq!(
        button_label(&rt, &active_toggle).as_deref(),
        Some("Thinking. Show thought details")
    );
    assert_eq!(
        snippet(&rt, &format!("{active}-snippet")).as_deref(),
        Some("Second check the parser.")
    );

    rt.update(|state, tx| {
        state.timeline.apply_event_at(
            &GatewayEvent::new(
                "message.delta",
                Some("live-runtime"),
                json!({"text": "The parser is ready."}),
            ),
            Some(13.0),
        );
        state.timeline.apply_event_at(
            &GatewayEvent::new(
                "message.complete",
                Some("live-runtime"),
                json!({"text": "The parser is ready."}),
            ),
            Some(13.0),
        );
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&active).is_none(),
        "finished thought joins the group"
    );
    assert!(
        rt.find(&format!("{active}-title-sheen")).is_none(),
        "settled thought should stop shimmering"
    );
    let group_label = button_label(&rt, &group_toggle).unwrap_or_default();
    assert!(
        group_label.contains("Worked for 3s") && group_label.contains("1 thought"),
        "group summary should include the settled thought: {group_label}"
    );

    click(&mut rt, &group_toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let thought_row = format!("tool-group-row-{id}-0");
    let thought_toggle = format!("{thought_row}-toggle");
    assert_eq!(
        button_label(&rt, &thought_toggle).as_deref(),
        Some("Thought for 3s. Show thought details")
    );
    assert_eq!(
        snippet(&rt, &format!("{thought_row}-snippet")).as_deref(),
        Some("First inspect the files.")
    );

    click(&mut rt, &thought_toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.thought_expanded(&action_key));
    assert_eq!(
        button_label(&rt, &thought_toggle).as_deref(),
        Some("Thought for 3s. Hide thought details")
    );
    assert!(rt.find(&format!("{thought_row}-body-slot")).is_some());
    let elements = rt.elements();
    let quote = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(&format!("{thought_row}-quote")))
        .expect("quoted thought rail");
    assert!(
        (quote.rect[2] - 2.0).abs() < 0.5,
        "thought quote line should be 2 pt wide, got {}",
        quote.rect[2]
    );
    assert!(
        quote.effective_fill.is_some(),
        "thought quote line should paint on the left side of the body"
    );
    assert!(
        quote.rect[3] > 10.0,
        "thought quote line should span the quoted body height, got {}",
        quote.rect[3]
    );
    assert!(elements.iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("First inspect the files."))
    }));
}

#[test]
fn history_reasoning_renders_inside_the_work_group() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.load_history(&[
        serde_json::from_value(json!({
            "role": "assistant",
            "text": "",
            "reasoning_content": "I should check the stored transcript before answering."
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "role": "assistant",
            "text": "Here is the stored answer."
        }))
        .unwrap(),
    ]);
    let id = state.timeline.entries()[0].id.clone();
    let group_toggle = format!("tool-group-toggle-{id}");
    let thought_toggle = format!("tool-group-row-{id}-0-toggle");
    let mut rt = runtime(state, true);
    let button_label = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.label)
    };
    assert_eq!(
        button_label(&rt, &group_toggle).as_deref(),
        Some("Worked, 1 thought. Expand agent actions")
    );
    assert_eq!(
        button_label(&rt, &thought_toggle).as_deref(),
        Some("Thought. Show thought details")
    );
    click(&mut rt, &group_toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    click(&mut rt, &thought_toggle);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert_eq!(
        button_label(&rt, &thought_toggle).as_deref(),
        Some("Thought. Hide thought details")
    );
    assert!(rt.find(&format!("tool-group-row-{id}-0-quote")).is_some());
    assert!(rt.elements().iter().any(|element| {
        element.text.as_deref().is_some_and(|text| {
            text.contains("I should check the stored transcript before answering.")
        })
    }));
}

#[test]
fn streaming_answer_reveals_buffered_text_line_by_line() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    let mut rt = runtime(state, true);
    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "message.delta",
            Some("live-runtime"),
            json!({"text": "First streamed line.\nSecond streamed line.\nThird streamed line."}),
        ));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    let id = rt.state.timeline.entries()[0].id.clone();
    let reveal_key = rt.state.stream_reveal_key_for(&id);
    let visible_lines =
        |rt: &Runtime<State>| rt.state.stream_reveal_line(&rt.state.timeline.entries()[0]);
    let text_contains = |rt: &Runtime<State>, needle: &str| {
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains(needle))
        })
    };
    assert_eq!(visible_lines(&rt), Some(1));
    assert!(text_contains(&rt, "First streamed line."));
    assert!(!text_contains(&rt, "Second streamed line."));

    rt.update(|state, tx| {
        assert!(state.reveal_next_stream_line(&reveal_key));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(visible_lines(&rt), Some(2));
    assert!(text_contains(&rt, "Second streamed line."));
    assert!(!text_contains(&rt, "Third streamed line."));

    rt.update(|state, tx| {
        assert!(state.reveal_next_stream_line(&reveal_key));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(visible_lines(&rt), Some(3));
    assert!(text_contains(&rt, "Third streamed line."));
    let line_rects: Vec<[f32; 4]> = (0..3)
        .map(|line| {
            let key = format!("entry-0-{id}-b0-line-{line}");
            rt.elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(key.as_str()))
                .unwrap_or_else(|| panic!("missing revealed line {line}"))
                .rect
        })
        .collect();
    assert!(
        line_rects[1][1] > line_rects[0][1] + 15.0 && line_rects[2][1] > line_rects[1][1] + 15.0,
        "streamed lines should render on separate lines: {line_rects:?}"
    );

    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "message.complete",
            Some("live-runtime"),
            json!({"text": "First streamed line.\nSecond streamed line.\nThird streamed line."}),
        ));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.stream_revealing(&rt.state.timeline.entries()[0]));
    assert!(text_contains(&rt, "First streamed line."));
    assert!(text_contains(&rt, "Second streamed line."));
    assert!(text_contains(&rt, "Third streamed line."));
}

fn state_with_terminal_tool_complete() -> State {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"terminal",
            "args":{"command":"curl -sL example.com"}
        }),
    ));
    state.handle_event(GatewayEvent::new(
        "tool.complete",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"terminal",
            "args":{"command":"curl -sL example.com"},
            "result":{
                "stdout":"200 image/jpeg 812476",
                "exit_code":0
            },
            "is_error":false
        }),
    ));
    state.clear_tool_action_preview();
    state
}

#[test]
fn tool_group_summary_renders_regular_label_with_bold_duration() {
    let state = State::demo_scene("demo");
    let tool_id = state
        .timeline
        .entries()
        .iter()
        .find(|entry| entry.role == hermes_protocol::EntryRole::Tool)
        .expect("demo timeline has a tool action")
        .id
        .clone();
    let rt = runtime(state, true);
    let elements = rt.elements();
    let label = elements
        .iter()
        .find(|element| {
            element.key.as_deref() == Some(&format!("tool-group-summary-label-{tool_id}"))
        })
        .expect("worked-for label");
    let duration = elements
        .iter()
        .find(|element| {
            element.key.as_deref() == Some(&format!("tool-group-summary-duration-{tool_id}"))
        })
        .expect("worked-for duration");
    assert_eq!(label.text.as_deref(), Some("Worked for"));
    assert_eq!(duration.text.as_deref(), Some("4m 41s"));
    let label_weight = label.text_style.as_ref().expect("label text style").weight;
    let duration_weight = duration
        .text_style
        .as_ref()
        .expect("duration text style")
        .weight;
    assert_eq!(label_weight, 400.0, "Worked for should be regular weight");
    assert_eq!(duration_weight, 600.0, "duration should be bold");
}

#[test]
fn running_tool_title_shimmers_and_stops_when_finished() {
    let state = state_with_live_tool(ToolActionPreview::Separate);
    let mut rt = runtime(state, true);
    assert!(rt.find("tool-group-active-row-t1-title-shimmer").is_some());
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| {
                element.key.as_deref() == Some("tool-group-active-row-t1-title-label")
            })
            .and_then(|element| element.text),
        Some("Run tests".to_owned())
    );
    let phase = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("tool-group-active-row-t1-title-sheen"))
            .and_then(|element| element.loop_phase)
    };
    let first = phase(&rt).expect("active tool title sheen loop");
    rt.frame(0.25);
    let next = phase(&rt).expect("active tool title sheen loop after frame");
    assert!(
        (next - first).abs() > 1e-6,
        "active tool title sheen should advance: {first} -> {next}"
    );

    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "tool.complete",
            Some("live-runtime"),
            json!({"tool_id":"t1","summary":"All passed"}),
        ));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("tool-group-active-row-t1-title-shimmer").is_none(),
        "completed tool should not keep the active title shimmer"
    );
    let elements = rt.elements();
    assert!(elements.iter().any(|element| {
        element.key.as_deref() == Some("tool-group-preview-row-t1-title")
            && element.text.as_deref() == Some("Run tests")
    }));
    assert!(!elements.iter().any(|element| {
        element
            .key
            .as_deref()
            .is_some_and(|key| key.starts_with("tool-group-preview-row-t1-title-shimmer"))
    }));
}

#[test]
fn tool_rows_are_transparent_and_only_expanded_output_has_a_surface() {
    let state = state_with_terminal_tool_complete();
    let mut rt = runtime(state, true);
    let card = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("tool-group-row-t1-0"))
            .expect("tool row")
    };
    assert!(
        card(&rt).effective_fill.is_none(),
        "outer tool row should not paint a card background"
    );
    click(&mut rt, "tool-group-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(
        card(&rt).effective_fill.is_none(),
        "collapsed nested tool row should stay transparent"
    );
    click(&mut rt, "tool-action-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let elements = rt.elements();
    let row = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("tool-group-row-t1-0"))
        .expect("expanded tool row");
    assert!(
        row.effective_fill.is_none(),
        "expanded tool row should stay transparent outside its output console"
    );
    let header = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("tool-action-toggle-t1"))
        .expect("tool header");
    assert_eq!(
        header.fill.a, 0.0,
        "tool header should keep a transparent authored fill while expanded"
    );
    let console = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("tool-group-row-t1-0-details-console"))
        .expect("expanded output console");
    assert!(
        console.effective_fill.is_some(),
        "expanded output console should own the background surface"
    );
    assert!(rt.find("tool-group-row-t1-0-details-rule").is_some());
}

fn state_with_live_tool(preview_mode: ToolActionPreview) -> State {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.tool_action_preview_mode = preview_mode;
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({"tool_id":"t1","name":"terminal","context":"Run tests","preview":"cargo test"}),
    ));
    state
}

fn state_with_completed_tool(preview_mode: ToolActionPreview) -> State {
    let mut state = state_with_live_tool(preview_mode);
    state.handle_event(GatewayEvent::new(
        "tool.complete",
        Some("live-runtime"),
        json!({"tool_id":"t1","summary":"All passed"}),
    ));
    state
}

#[test]
fn running_tool_stays_visible_with_spinners_until_finished() {
    let state = state_with_live_tool(ToolActionPreview::Separate);
    let expiry = state
        .tool_action_preview
        .as_ref()
        .expect("a new action arms a preview")
        .expires_at;
    let group_key = format!("{}:t1", state.transcript_epoch());
    let mut rt = runtime(state, true);
    assert!(!rt.state.tool_group_expanded(&group_key));
    assert!(
        rt.find("tool-group-spinner-t1").is_some(),
        "the working-for header should show a spinner while the tool runs"
    );
    assert!(
        rt.find("tool-group-active-row-t1").is_some(),
        "a running tool entry must stay visible outside the collapsed group"
    );
    assert!(
        rt.find("tool-group-active-row-t1-spinner").is_some(),
        "the running tool entry should show its own spinner"
    );
    assert!(rt.find("tool-group-preview-row-t1").is_none());

    // The collapsed active card keeps equal top and bottom padding around its header instead of
    // reserving an empty flex gap for the zero-height details body.
    let elements = rt.elements();
    let card = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("tool-group-active-row-t1"))
        .expect("active row card")
        .rect;
    let header = elements
        .iter()
        .filter(|element| element.key.as_deref() == Some("tool-action-toggle-t1"))
        .map(|element| element.rect)
        .find(|rect| rect[1] >= card[1] && rect[1] < card[1] + card[3])
        .expect("active row header");
    let top_inset = header[1] - card[1];
    let bottom_inset = card[1] + card[3] - (header[1] + header[3]);
    assert!(
        (top_inset - bottom_inset).abs() < 0.5,
        "collapsed active tool card padding should be symmetric: top={top_inset}, bottom={bottom_inset}"
    );

    // The preview timeout must not hide a tool that is still running.
    // The preview timeout must not hide a tool that is still running.
    rt.update(|state, tx| {
        assert!(state.expire_tool_action_preview_at(expiry + 0.1));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.tool_action_preview.is_none());
    assert!(rt.find("tool-group-active-row-t1").is_some());
    assert!(rt.find("tool-group-active-row-t1-spinner").is_some());
    assert!(rt.find("tool-group-spinner-t1").is_some());

    // Expanding the group moves the active row into its body but keeps both spinners alive.
    click(&mut rt, "tool-group-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.find("tool-group-active-row-t1").is_none());
    assert!(rt.find("tool-group-row-t1-0-spinner").is_some());
    assert!(rt.find("tool-group-spinner-t1").is_some());
    click(&mut rt, "tool-group-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    // Finishing the tool stops both spinners and collapses the row into the group; the
    // completed-action preview then fades out and leaves the group header.
    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "tool.complete",
            Some("live-runtime"),
            json!({"tool_id":"t1","summary":"All passed"}),
        ));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("tool-group-active-row-t1").is_none());
    assert!(rt.find("tool-group-active-row-t1-spinner").is_none());
    assert!(rt.find("tool-group-spinner-t1").is_none());
    assert!(rt.find("tool-group-preview-row-t1").is_some());
    let expiry = rt
        .state
        .tool_action_preview
        .as_ref()
        .expect("completion arms a preview")
        .expires_at;
    rt.update(|state, tx| {
        assert!(state.expire_tool_action_preview_at(expiry + 0.1));
        tx.animated();
    });
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("tool-group-preview-row-t1").is_none());
    assert!(rt.find("tool-group-toggle-t1").is_some());
}

#[test]
fn new_live_actions_preview_separately_while_collapsed_then_hide() {
    let state = state_with_completed_tool(ToolActionPreview::Separate);
    let expiry = state
        .tool_action_preview
        .as_ref()
        .expect("a completed action arms a preview")
        .expires_at;
    let group_key = format!("{}:t1", state.transcript_epoch());
    let mut rt = runtime(state, true);
    assert!(!rt.state.tool_group_expanded(&group_key));
    assert!(rt.find("tool-group-active-row-t1").is_none());
    assert!(rt.find("tool-group-preview-row-t1").is_some());
    assert!(rt.find("tool-group-inline-preview-t1").is_none());

    rt.update(|state, tx| {
        assert!(state.expire_tool_action_preview_at(expiry + 0.1));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.tool_action_preview.is_none());
    assert!(rt.find("tool-group-preview-row-t1").is_none());
    assert!(rt.find("tool-group-toggle-t1").is_some());
}

#[test]
fn new_live_action_preview_fades_in_and_out() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    let mut rt = runtime(state, true);
    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "tool.start",
            Some("live-runtime"),
            json!({"tool_id":"t1","name":"terminal","context":"Run tests","preview":"cargo test"}),
        ));
        state.handle_event(GatewayEvent::new(
            "tool.complete",
            Some("live-runtime"),
            json!({"tool_id":"t1","summary":"All passed"}),
        ));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    let preview_opacity = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .rev()
            .find(|element| element.key.as_deref() == Some("tool-group-preview-row-t1"))
            .map(|element| element.opacity)
    };
    let entering = preview_opacity(&rt).expect("preview row mounts when the action completes");
    assert!(
        entering < 1.0,
        "preview row should fade in from transparent, opacity={entering}"
    );
    assert!(rt.animating, "preview fade-in should be animating");
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    let settled = preview_opacity(&rt).expect("preview row stays mounted");
    assert!(
        (settled - 1.0).abs() < 0.01,
        "preview row should settle opaque, opacity={settled}"
    );

    let expiry = rt
        .state
        .tool_action_preview
        .as_ref()
        .expect("preview still tracked")
        .expires_at;
    rt.update(|state, tx| {
        assert!(state.expire_tool_action_preview_at(expiry + 0.1));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    let exiting = rt
        .elements()
        .into_iter()
        .rev()
        .find(|element| element.key.as_deref() == Some("tool-group-preview-row-t1"))
        .expect("preview row should remain mounted while fading out");
    assert!(exiting.exiting, "expired preview should play its exit fade");
    assert!(
        exiting.opacity < 1.0,
        "preview row should fade out, opacity={}",
        exiting.opacity
    );
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find("tool-group-preview-row-t1").is_none(),
        "preview row should unmount after the exit fade"
    );
}

#[test]
fn new_live_action_inline_preview_fades_in_and_out() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.tool_action_preview_mode = ToolActionPreview::Inline;
    let mut rt = runtime(state, true);
    rt.update(|state, tx| {
        state.handle_event(GatewayEvent::new(
            "tool.start",
            Some("live-runtime"),
            json!({"tool_id":"t1","name":"terminal","context":"Run tests","preview":"cargo test"}),
        ));
        state.handle_event(GatewayEvent::new(
            "tool.complete",
            Some("live-runtime"),
            json!({"tool_id":"t1","summary":"All passed"}),
        ));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    let preview_opacity = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .rev()
            .find(|element| element.key.as_deref() == Some("tool-group-inline-preview-t1"))
            .map(|element| element.opacity)
    };
    let entering = preview_opacity(&rt).expect("inline preview mounts when the action completes");
    assert!(
        entering < 1.0,
        "inline preview should fade in, opacity={entering}"
    );
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    let settled = preview_opacity(&rt).expect("inline preview stays mounted");
    assert!(
        (settled - 1.0).abs() < 0.01,
        "inline preview should settle opaque, opacity={settled}"
    );

    let expiry = rt
        .state
        .tool_action_preview
        .as_ref()
        .expect("preview still tracked")
        .expires_at;
    rt.update(|state, tx| {
        assert!(state.expire_tool_action_preview_at(expiry + 0.1));
        tx.animated();
    });
    rt.frame(1.0 / 60.0);
    let exiting = rt
        .elements()
        .into_iter()
        .rev()
        .find(|element| element.key.as_deref() == Some("tool-group-inline-preview-t1"))
        .expect("inline preview should remain mounted while fading out");
    assert!(exiting.exiting, "inline preview should play its exit fade");
    assert!(exiting.opacity < 1.0);
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find("tool-group-inline-preview-t1").is_none());
}

#[test]
fn new_live_actions_preview_inline_after_the_header_then_hide() {
    let state = state_with_completed_tool(ToolActionPreview::Inline);
    let expiry = state
        .tool_action_preview
        .as_ref()
        .expect("a completed action arms a preview")
        .expires_at;
    let mut rt = runtime(state, true);
    assert!(rt.find("tool-group-inline-preview-t1").is_some());
    assert!(rt.find("tool-group-preview-row-t1").is_none());
    assert!(rt.find("tool-group-active-row-t1").is_none());

    rt.update(|state, tx| {
        assert!(state.expire_tool_action_preview_at(expiry + 0.1));
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.tool_action_preview.is_none());
    assert!(rt.find("tool-group-inline-preview-t1").is_none());
    assert!(rt.find("tool-group-toggle-t1").is_some());
}

#[test]
fn agent_description_and_schema_driven_config_edit_in_demo() {
    let mut rt = runtime(State::demo_scene("agents"), true);
    rt.update(|state, tx| {
        state.agent_description_draft = rune::TextEdit::new("Primary-source research.");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("agent-description-dirty").is_some());
    click(&mut rt, "agent-description-save");
    let research = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "research")
        .unwrap();
    assert_eq!(research.description, "Primary-source research.");
    assert!(rt.find("agent-description-dirty").is_none());

    click(&mut rt, "agent-tab-chat");
    assert!(rt.find("agent-config-section").is_some());
    assert!(rt.find("agent-config-display-personality-select").is_some());
    assert!(rt.find("agent-config-display-show_reasoning").is_some());
    assert!(rt.find("agent-config-timezone-select").is_some());
    assert!(
        rt.find("agent-config-agent-image_input_mode-select")
            .is_some()
    );

    click(&mut rt, "agent-config-display-personality-select");
    assert!(
        rt.find("agent-config-display-personality-option-2")
            .is_some()
    );
    click(&mut rt, "agent-config-display-personality-option-2");
    assert_eq!(
        rt.state.agent_config_drafts.get("display.personality"),
        Some(&json!("concise"))
    );
    click(&mut rt, "agent-config-display-show_reasoning");
    assert_eq!(
        rt.state.agent_config_drafts.get("display.show_reasoning"),
        Some(&json!(false))
    );
    assert!(rt.find("agent-config-dirty").is_some());
    click(&mut rt, "agent-config-save");
    assert_eq!(
        rt.state.agent_config_values.get("display.personality"),
        Some(&json!("concise"))
    );
    assert_eq!(
        rt.state.agent_config_values.get("display.show_reasoning"),
        Some(&json!(false))
    );
    assert!(rt.find("agent-config-dirty").is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("configuration saved")
    );

    click(&mut rt, "agent-tab-workspace");
    assert!(rt.find("agent-config-terminal-cwd-input").is_some());
    assert!(
        rt.find("agent-config-desktop-repo_scan_roots-scroll")
            .is_some()
    );
    assert!(
        rt.find("agent-config-desktop-repo_scan_exclude_paths-scroll")
            .is_some()
    );
    click(&mut rt, "agent-tab-memory");
    assert!(rt.find("agent-config-memory-provider-select").is_some());
    assert!(
        rt.find("agent-config-compression-protect_last_n-input")
            .is_some()
    );
    rt.update(|state, tx| {
        state
            .agent_config_text
            .get_mut("compression.protect_last_n")
            .unwrap()
            .text = "12".to_owned();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    for _ in 0..3 {
        rt.wheel(800.0, 500.0, -2000.0);
        rt.frame(1.0 / 60.0);
    }
    click(&mut rt, "agent-config-save");
    assert_eq!(
        rt.state
            .agent_config_values
            .get("compression.protect_last_n"),
        Some(&json!(12))
    );

    rt.update(|state, tx| {
        state
            .agent_config_text
            .get_mut("compression.threshold")
            .unwrap()
            .text = "oops".to_owned();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "agent-config-save");
    assert!(rt.find("agent-error-banner").is_some());
    assert!(
        rt.state
            .agent_error
            .as_deref()
            .unwrap_or("")
            .contains("Enter a number for Compression threshold")
    );
    click(&mut rt, "agent-config-cancel");
    assert!(!rt.state.agent_config_dirty());
}

#[test]
fn agent_config_text_inputs_accept_typing_in_demo() {
    let mut rt = runtime(State::demo_scene("agent-workspace"), true);
    assert!(rt.find("agent-config-terminal-cwd-input").is_some());
    click(&mut rt, "agent-config-terminal-cwd-input");
    rt.key(KeyEvent {
        key: Key::Text("X".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .agent_config_text
            .get("terminal.cwd")
            .is_some_and(|edit| edit.text.contains('X')),
        "text input should accept typing: {:?}",
        rt.state
            .agent_config_text
            .get("terminal.cwd")
            .map(|e| &e.text)
    );
    assert!(rt.state.agent_config_dirty());
}

#[test]
fn agent_capability_pages_toggle_and_save_in_demo() {
    let mut rt = runtime(State::demo_scene("agent-skills"), true);
    assert!(rt.find("agent-skills").is_some());
    assert!(rt.find("agent-skill-0").is_some());
    assert!(rt.find("agent-skill-3").is_some());
    click(&mut rt, "agent-skill-0");
    click(&mut rt, "agent-skills-save");
    let desc = rt.state.agent_describe.as_ref().unwrap();
    assert!(desc.skills[0].enabled);
    assert!(!rt.state.agent_skills_dirty());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("skills updated")
    );

    let mut rt = runtime(State::demo_scene("agent-toolsets"), true);
    assert!(rt.find("agent-toolsets").is_some());
    assert!(rt.find("agent-toolset-0").is_some());
    assert!(rt.find("agent-toolset-5").is_some());
    click(&mut rt, "agent-toolset-3");
    assert!(rt.find("agent-toolsets-mode").is_some());
    click(&mut rt, "agent-toolsets-save");
    let desc = rt.state.agent_describe.as_ref().unwrap();
    assert!(desc.toolsets_pinned);
    assert!(desc.toolsets[3].enabled);
    assert!(!rt.state.agent_toolsets_dirty());
    click(&mut rt, "agent-toolsets-reset-default");
    click(&mut rt, "agent-toolsets-save");
    let desc = rt.state.agent_describe.as_ref().unwrap();
    assert!(!desc.toolsets_pinned);
    assert!(!desc.toolsets[3].enabled);
    assert!(!rt.state.agent_toolsets_dirty());

    let mut rt = runtime(State::demo_scene("agent-mcp"), true);
    assert!(rt.find("agent-mcp").is_some());
    assert!(rt.find("agent-mcp-0").is_some());
    assert!(rt.find("agent-mcp-1").is_some());
    click(&mut rt, "agent-mcp-1");
    click(&mut rt, "agent-mcp-save");
    let desc = rt.state.agent_describe.as_ref().unwrap();
    assert!(desc.mcp_servers[1].enabled);
    assert!(!rt.state.agent_mcp_dirty());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("MCP servers updated")
    );
}

#[test]
fn light_scene_uses_the_light_palette() {
    let rt = runtime(State::demo_scene("light"), false);
    assert_eq!(rt.state.appearance, Some(false));
    assert!(rt.find("composer").is_some());
}

fn set_text(rt: &mut Runtime<State>, update: impl FnOnce(&mut State)) {
    rt.update(|state, tx| {
        update(state);
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
}

#[test]
fn agents_panel_is_full_size_with_back_button_and_agent_search() {
    let mut rt = runtime(State::demo_scene("agents"), true);
    let (panel_x, panel_y) = rt.find("agents-panel").expect("full-size agents panel");
    assert!(
        (panel_x - 620.0).abs() < 1.0 && (panel_y - 400.0).abs() < 1.0,
        "agents panel should fill the 1240x800 window, got center ({panel_x}, {panel_y})"
    );
    let composer = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer"))
        .expect("chat stays mounted behind agent settings");
    assert!(
        composer.inert,
        "chat should be inert while the full-window agent page covers it"
    );
    assert!(rt.find("agent-sidebar").is_some());
    assert!(rt.find("agents-back-to-app").is_some());
    assert!(rt.find("agent-search").is_some());
    assert!(rt.find("agent-tabs").is_some());
    for key in [
        "agent-tab-general",
        "agent-tab-instructions",
        "agent-tab-model",
        "agent-tab-chat",
        "agent-tab-memory",
        "agent-tab-workspace",
        "agent-tab-limits",
        "agent-tab-safety",
        "agent-tab-skills",
        "agent-tab-toolsets",
        "agent-tab-mcp",
    ] {
        assert!(rt.find(key).is_some(), "missing agent page nav `{key}`");
    }

    set_text(&mut rt, |state| {
        state.agent_search = rune::TextEdit::new("program");
    });
    assert!(rt.find("agent-row-2").is_some());
    assert!(rt.find("agent-row-0").is_none());
    assert!(rt.find("agent-row-1").is_none());

    set_text(&mut rt, |state| {
        state.agent_search = rune::TextEdit::new("zzz");
    });
    assert!(rt.find("agent-search-empty").is_some());
    assert!(rt.find("agent-row-0").is_none());

    set_text(&mut rt, |state| {
        state.agent_search = rune::TextEdit::new("");
    });
    assert!(rt.find("agent-row-0").is_some());
    assert!(rt.find("agent-row-1").is_some());
    assert!(rt.find("agent-row-2").is_some());

    click(&mut rt, "agents-back-to-app");
    assert!(!rt.state.agents_open);
    assert!(rt.find("agents-panel").is_none());
    assert!(rt.find("composer").is_some());
    assert_eq!(rt.state.agent_search.text, "");
}

#[test]
fn agent_instructions_tab_saves_cancels_and_counts_characters_in_demo() {
    let mut rt = runtime(State::demo_scene("agents"), true);
    assert!(rt.find("agent-tabs").is_some());
    assert!(rt.find("agent-identity").is_some());
    click(&mut rt, "agent-tab-instructions");
    assert!(rt.find("agent-instructions").is_some());
    assert!(rt.find("agent-soul-scroll").is_some());
    assert!(rt.find("agent-soul-input").is_some());
    assert!(rt.find("agent-soul-count").is_some());
    assert!(
        rt.state.agent_soul_baseline.contains("# Research"),
        "demo instructions seed the baseline, got {:?}",
        rt.state.agent_soul_baseline
    );
    assert!(rt.find("agent-soul-dirty").is_none());

    set_text(&mut rt, |state| {
        state.agent_soul_draft = rune::TextEdit::new("Be concise.\nCite sources.");
    });
    assert!(rt.find("agent-soul-dirty").is_some());
    click(&mut rt, "agent-soul-cancel");
    assert_eq!(rt.state.agent_soul_draft.text, rt.state.agent_soul_baseline);
    assert!(rt.find("agent-soul-dirty").is_none());

    set_text(&mut rt, |state| {
        state.agent_soul_draft = rune::TextEdit::new("Be concise.");
    });
    click(&mut rt, "agent-soul-save");
    assert_eq!(rt.state.agent_soul_baseline, "Be concise.");
    assert_eq!(rt.state.agent_soul_draft.text, "Be concise.");
    assert!(rt.find("agent-soul-dirty").is_none());
    assert!(rt.state.agent_error.is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("instructions saved")
    );

    // The saved instructions belong to the selected profile only.
    click(&mut rt, "agent-row-0");
    assert_eq!(rt.state.agent_settings_profile.as_deref(), Some("default"));
    click(&mut rt, "agent-tab-instructions");
    assert!(
        rt.state.agent_soul_draft.text.contains("# Hermes"),
        "switching agents loads their own SOUL.md, got {:?}",
        rt.state.agent_soul_draft.text
    );
    click(&mut rt, "agent-row-1");
    click(&mut rt, "agent-tab-instructions");
    assert_eq!(rt.state.agent_soul_draft.text, "Be concise.");
}

#[test]
fn agent_model_tab_pins_a_model_and_handles_confirmation_in_demo() {
    let mut rt = runtime(State::demo_scene("agents"), true);
    click(&mut rt, "agent-tab-model");
    assert!(rt.find("agent-model").is_some());
    assert!(rt.find("agent-model-current").is_some());
    assert!(rt.find("agent-model-0-0").is_some());
    assert!(rt.find("agent-model-0-1").is_some());
    assert!(rt.find("agent-model-provider-1").is_some());

    click(&mut rt, "agent-model-0-1");
    let research = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "research")
        .unwrap();
    assert_eq!(research.provider.as_deref(), Some("anthropic"));
    assert_eq!(research.model.as_deref(), Some("claude-opus-4.1"));
    assert_eq!(
        rt.state
            .agent_describe
            .as_ref()
            .map(|desc| desc.model.default.as_str()),
        Some("claude-opus-4.1")
    );
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Research now uses Anthropic · claude-opus-4.1")
    );

    // A guarded model answers confirm_required; the confirmation card is explicit and Cancel
    // leaves the saved pin untouched.
    set_text(&mut rt, |state| {
        state.pending_agent_model_confirmation = Some(crate::state::AgentModelConfirmation {
            profile: "research".to_owned(),
            provider: "opencode-go".to_owned(),
            provider_label: "OpenCode Go".to_owned(),
            model: "deepseek-v4-flash".to_owned(),
            message: "This model can be expensive; confirm to pin it.".to_owned(),
        });
    });
    assert!(rt.find("agent-model-confirm-card").is_some());
    click(&mut rt, "agent-model-confirm-no");
    assert!(rt.state.pending_agent_model_confirmation.is_none());
    assert!(rt.find("agent-model-confirm-card").is_none());
    let research = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "research")
        .unwrap();
    assert_eq!(research.model.as_deref(), Some("claude-opus-4.1"));

    set_text(&mut rt, |state| {
        state.pending_agent_model_confirmation = Some(crate::state::AgentModelConfirmation {
            profile: "research".to_owned(),
            provider: "opencode-go".to_owned(),
            provider_label: "OpenCode Go".to_owned(),
            model: "deepseek-v4-flash".to_owned(),
            message: "This model can be expensive; confirm to pin it.".to_owned(),
        });
    });
    click(&mut rt, "agent-model-confirm-yes");
    let research = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "research")
        .unwrap();
    assert_eq!(research.provider.as_deref(), Some("opencode-go"));
    assert_eq!(research.model.as_deref(), Some("deepseek-v4-flash"));
    assert!(rt.state.pending_agent_model_confirmation.is_none());
    assert!(rt.find("agent-model-confirm-card").is_none());
}

#[test]
fn agent_dialogs_create_duplicate_rename_and_delete_in_demo() {
    let mut rt = runtime(State::demo_scene("agents"), true);

    // New agent from a fresh profile with optional SOUL.md.
    click(&mut rt, "agent-create");
    assert!(rt.find("agent-create-dialog").is_some());
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("scout");
        state.agent_dialog_soul = rune::TextEdit::new("You are Scout.");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "agent-clone-source-none");
    assert!(rt.state.agent_dialog_clone_from.is_none());
    click(&mut rt, "agent-create-submit");
    assert!(rt.state.profiles.iter().any(|row| row.name == "scout"));
    assert_eq!(rt.state.agent_settings_profile.as_deref(), Some("scout"));
    assert!(rt.find("agent-create-dialog").is_none());
    click(&mut rt, "agent-tab-instructions");
    assert_eq!(rt.state.agent_soul_draft.text, "You are Scout.");

    // Empty, invalid and duplicate names disable the submit button and show a live reason.
    click(&mut rt, "agent-create");
    assert!(
        element_disabled(&rt, "agent-create-submit"),
        "an empty name must disable Create agent"
    );
    assert!(rt.find("agent-create-name-error").is_none());
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("Bad Name");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_disabled(&rt, "agent-create-submit"));
    assert!(
        element_text(&rt, "agent-create-name-error").contains("lowercase"),
        "an invalid name should explain the rule next to the field"
    );
    // Clicking a disabled button must not submit or set the banner.
    click(&mut rt, "agent-create-submit");
    assert!(rt.find("agent-create-dialog").is_some());
    assert!(rt.state.agent_error.is_none());
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("research");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_disabled(&rt, "agent-create-submit"));
    assert!(
        element_text(&rt, "agent-create-name-error").contains("already exists"),
        "a taken name should be reported as already existing"
    );
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("scout-two");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!element_disabled(&rt, "agent-create-submit"));
    assert!(rt.find("agent-create-name-error").is_none());
    click(&mut rt, "agent-create-cancel");
    assert!(rt.find("agent-create-dialog").is_none());

    // Duplicate an existing agent; the copy inherits its model/provider pin.
    let research_index = rt
        .state
        .profiles
        .iter()
        .position(|row| row.name == "research")
        .unwrap();
    click(&mut rt, &format!("agent-row-{research_index}"));
    click(&mut rt, "agent-duplicate");
    assert_eq!(
        rt.state.agent_dialog_clone_from.as_deref(),
        Some("research")
    );
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("research-copy");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "agent-create-submit");
    let copy = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "research-copy")
        .expect("duplicated agent");
    assert_eq!(copy.provider.as_deref(), Some("opencode-go"));
    assert_eq!(copy.model.as_deref(), Some("deepseek-v4-flash"));

    // Canonical rename of a non-default agent.
    click(&mut rt, "agent-tab-general");
    click(&mut rt, "agent-rename");
    assert!(rt.find("agent-rename-dialog").is_some());
    for invalid in ["", "Bad Name"] {
        let owned = invalid.to_owned();
        rt.update(move |state, tx| {
            state.agent_dialog_name = rune::TextEdit::new(owned.clone());
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        assert!(
            element_disabled(&rt, "agent-rename-submit"),
            "rename must be disabled for `{invalid}`"
        );
    }
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("research-2");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!element_disabled(&rt, "agent-rename-submit"));
    click(&mut rt, "agent-rename-submit");
    assert!(
        rt.state
            .profiles
            .iter()
            .all(|row| row.name != "research-copy")
    );
    assert!(rt.state.profiles.iter().any(|row| row.name == "research-2"));
    assert_eq!(
        rt.state.agent_settings_profile.as_deref(),
        Some("research-2")
    );

    // Default agent presentation rename keeps the canonical id `default`.
    click(&mut rt, "agent-row-0");
    click(&mut rt, "agent-rename");
    rt.update(|state, tx| {
        state.agent_dialog_name = rune::TextEdit::new("Hermes Prime");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    click(&mut rt, "agent-rename-submit");
    let default = rt
        .state
        .profiles
        .iter()
        .find(|row| row.name == "default")
        .unwrap();
    assert_eq!(default.display_name, "Hermes Prime");
    assert_eq!(crate::state::profile_label_for(default), "Hermes Prime");

    // Default agents cannot be deleted; a normal agent asks for confirmation first.
    rt.state.open_delete_agent_dialog();
    assert!(rt.state.agent_dialog == crate::state::AgentDialog::None);
    assert!(
        rt.state
            .agent_error
            .as_deref()
            .unwrap_or("")
            .contains("cannot be deleted")
    );
    rt.frame(1.0 / 60.0);
    let programmer_index = rt
        .state
        .profiles
        .iter()
        .position(|row| row.name == "programmer")
        .unwrap();
    click(&mut rt, &format!("agent-row-{programmer_index}"));
    click(&mut rt, "agent-delete");
    assert!(rt.find("agent-delete-dialog").is_some());
    click(&mut rt, "agent-delete-cancel");
    assert!(rt.state.profiles.iter().any(|row| row.name == "programmer"));
    click(&mut rt, "agent-delete");
    click(&mut rt, "agent-delete-submit");
    assert!(rt.state.profiles.iter().all(|row| row.name != "programmer"));
    assert!(rt.find("agent-delete-dialog").is_none());

    // Making another agent the default protects it from deletion too.
    let scout_index = rt
        .state
        .profiles
        .iter()
        .position(|row| row.name == "scout")
        .unwrap();
    click(&mut rt, &format!("agent-row-{scout_index}"));
    click(&mut rt, "agent-make-default");
    assert_eq!(rt.state.default_profile.as_deref(), Some("scout"));
    assert!(rt.state.is_default_agent("scout"));
    assert!(rt.find("agent-default-badge").is_some());
    rt.state.open_delete_agent_dialog();
    assert!(rt.state.agent_dialog == crate::state::AgentDialog::None);
    assert!(
        rt.state
            .agent_error
            .as_deref()
            .unwrap_or("")
            .contains("cannot be deleted")
    );
}

#[test]
fn agent_settings_empty_roster_and_model_catalog_states_render() {
    let mut state = State::demo_scene("agents");
    state.profiles.clear();
    state.agent_settings_profile = None;
    state.agent_describe = None;
    state.agent_model_providers.clear();
    let rt = runtime(state, true);
    assert!(rt.find("agent-empty-detail").is_some());
    assert!(rt.find("agent-create").is_some());
}

#[test]
fn closing_image_lightbox_keeps_transcript_scroll_position() {
    let mut state = State::demo_scene("media");
    state.timeline = hermes_protocol::Timeline::new();
    for index in 0..5 {
        state
            .timeline
            .add_user_message(&format!("Filler question {index}"), None);
        state.timeline.apply_event(&GatewayEvent::new(
            "message.complete",
            Some("demo-runtime"),
            json!({"text": format!("Filler reply {index}\n\n{}", "Some long reply text to take space. ".repeat(8))}),
        ));
    }
    state
        .timeline
        .add_user_message("Show me a picture of a cat", None);
    state.timeline.apply_event(&GatewayEvent::new(
        "message.start",
        Some("demo-runtime"),
        json!({}),
    ));
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        Some("demo-runtime"),
        json!({"text": "MEDIA:/home/wysota/.hermes/cache/scratch/cat.jpg\n\nA sleepy orange tabby on a bed. Demo fixture loaded from `MEDIA:` — no gateway call."}),
    ));
    let mut rt = runtime(state, true);
    let transcript_key = rt
        .elements()
        .into_iter()
        .find_map(|e| {
            e.key
                .as_deref()
                .filter(|key| key.starts_with("transcript-demo") && e.scroll_axes[1])
                .map(str::to_owned)
        })
        .expect("transcript viewport");
    let initial = rt
        .scroll_offset_f64(&transcript_key)
        .expect("initial scroll offset")
        .1;
    let max = rt.scroll_max_f64(&transcript_key).expect("scroll range").1;
    assert!(
        (initial - max).abs() < 0.5 && initial > 200.0,
        "transcript should start pinned to bottom: offset={initial}, max={max}"
    );
    rt.wheel(800.0, 300.0, 120.0);
    for _ in 0..30 {
        rt.frame(1.0 / 120.0);
    }
    let before = rt
        .scroll_offset_f64(&transcript_key)
        .expect("scrolled offset")
        .1;
    assert!(
        before < initial - 50.0,
        "test should start away from the bottom, offset={before} initial={initial}"
    );
    let image_key = rt
        .elements()
        .into_iter()
        .find_map(|e| {
            e.key
                .as_deref()
                .filter(|key| key.ends_with("-img") && !key.starts_with("image-viewer"))
                .map(str::to_owned)
        })
        .expect("image key");

    click(&mut rt, &image_key);
    assert!(rt.state.image_viewer.is_some());
    for _ in 0..100 {
        rt.frame(1.0 / 120.0);
    }
    let while_open = rt
        .scroll_offset_f64(&transcript_key)
        .expect("offset while open")
        .1;
    assert!(
        (while_open - before).abs() < 0.5,
        "opening the image should keep transcript scroll {before}, got {while_open}"
    );

    click(&mut rt, "image-viewer-close");
    assert!(rt.state.image_viewer.is_none());
    for _ in 0..100 {
        rt.frame(1.0 / 120.0);
    }
    let after = rt
        .scroll_offset_f64(&transcript_key)
        .expect("offset after close")
        .1;
    assert!(
        (after - before).abs() < 0.5,
        "closing the image should keep transcript scroll {before}, got {after} (bottom is {max})"
    );
}

#[test]
fn long_transcript_renders_recent_tail_first_then_loads_older_chunks() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    for index in 0..28 {
        state
            .timeline
            .add_user_message(&format!("Question {index}"), None);
        state.timeline.apply_event(&GatewayEvent::new(
            "message.complete",
            Some("demo-runtime"),
            json!({"text": format!("Answer {index}")}),
        ));
    }
    let entries = state.timeline.entries().to_vec();
    let total = entries.len();
    state.seed_transcript_render_window();
    let start = state.transcript_render_start();
    assert_eq!(start, total - 16);

    let mut rt = runtime(state, true);
    let body_key = |index: usize| format!("entry-{index}-{}-body", entries[index].id);
    let bubble_key = |index: usize| format!("entry-{index}-{}-bubble", entries[index].id);
    let rect_of = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key}"))
            .rect
    };
    assert!(
        rt.find(&body_key(total - 1)).is_some(),
        "newest answer should render on the first paint"
    );
    assert!(
        rt.find(&bubble_key(0)).is_none(),
        "oldest message should wait for its background chunk"
    );
    let last_before = rect_of(&rt, &body_key(total - 1));
    let mut steps = 0;
    while rt.state.transcript_render_start() > 0 {
        let before = rt.state.transcript_render_start();
        rt.update(|s, tx| {
            assert!(s.advance_transcript_render_window());
            tx.instant();
        });
        rt.frame(1.0 / 60.0);
        let after = rt.state.transcript_render_start();
        assert!(after < before && before - after <= 12);
        let last_after = rect_of(&rt, &body_key(total - 1));
        assert!(
            (last_after[1] - last_before[1]).abs() < 1.5,
            "the pinned newest message should not jump as older chunks prepend, before={last_before:?} after={last_after:?}"
        );
        steps += 1;
    }
    assert_eq!(rt.state.transcript_render_start(), 0);
    assert!(rt.find(&bubble_key(0)).is_some());
    assert!(
        steps >= 3,
        "older entries should arrive over several chunks"
    );
}

#[test]
fn transcript_prepend_keeps_scrolled_up_reading_position() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    for index in 0..20 {
        state
            .timeline
            .add_user_message(&format!("Question {index}"), None);
        state.timeline.apply_event(&GatewayEvent::new(
            "message.complete",
            Some("demo-runtime"),
            json!({"text": format!("Answer {index}")}),
        ));
    }
    let entries = state.timeline.entries().to_vec();
    let total = entries.len();
    state.seed_transcript_render_window();
    let mut rt = runtime(state, true);
    assert!(rt.state.transcript_render_start() > 0);
    rt.wheel(800.0, 300.0, 60.0);
    for _ in 0..40 {
        rt.frame(1.0 / 120.0);
    }
    let key = format!("entry-{}-{}-body", total - 1, entries[total - 1].id);
    let before = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&key))
        .expect("newest body")
        .rect;
    rt.update(|s, tx| {
        assert!(s.advance_transcript_render_window());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let after = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&key))
        .expect("newest body after prepend")
        .rect;
    assert!(
        (after[1] - before[1]).abs() < 1.5,
        "scroll anchor should hold the reading position while older entries prepend: before={before:?} after={after:?}"
    );
}

#[test]
fn full_page_panels_keep_long_chat_mounted_without_fade_or_relayout() {
    let mut state = State::demo_scene("demo");
    state.timeline = hermes_protocol::Timeline::new();
    for index in 0..40 {
        state.timeline.add_user_message(
            &format!("Turn {index}: explain the next step in detail"),
            None,
        );
        let reply = format!(
            "## Turn {index}\n\nParagraph with **bold** and `code`.\n\n- one\n- two\n\n```rust\nfn f() {{ println!(\"{index}\"); }}\n```\n\n{}",
            "More explanatory text. ".repeat(4)
        );
        state.timeline.apply_event(&GatewayEvent::new(
            "message.complete",
            Some("demo-runtime"),
            json!({"text": reply}),
        ));
    }
    let mut rt = runtime(state, true);
    let transcript_key = rt
        .elements()
        .into_iter()
        .find_map(|element| {
            element
                .key
                .filter(|key| key.starts_with("transcript-demo") && element.scroll_axes[1])
        })
        .expect("transcript viewport");
    let max = rt.scroll_max_f64(&transcript_key).expect("scroll range").1;
    rt.wheel(800.0, 300.0, 160.0);
    for _ in 0..40 {
        rt.frame(1.0 / 120.0);
    }
    rt.pointer_leave();
    let before = rt
        .scroll_offset_f64(&transcript_key)
        .expect("scrolled offset")
        .1;
    assert!(
        before < max - 50.0,
        "test should be scrolled away from bottom"
    );

    rt.update(|state, _tx| state.open_agents_panel());
    rt.frame(1.0 / 60.0);
    assert!(rt.find("agents-panel").is_some());
    assert!(
        !rt.animating,
        "opening a full page should not fade the chat"
    );
    let inert = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer"))
        .expect("chat stays mounted behind agents")
        .inert;
    assert!(inert, "chat should be inert behind agent management");
    rt.update(|state, tx| {
        state.agent_search = rune::TextEdit::new("research");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);

    click(&mut rt, "agents-back-to-app");
    assert!(!rt.state.agents_open);
    assert!(rt.find("agents-panel").is_none());
    assert!(
        !rt.animating,
        "returning to chat should not fade the whole tree"
    );
    let composer = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer"))
        .expect("chat still mounted after Back");
    assert!(!composer.inert, "chat should be interactive again");
    assert!(
        rt.stats.layout_solver_visits < 100,
        "returning should reuse cached layout, got {} visits",
        rt.stats.layout_solver_visits
    );
    let after = rt
        .scroll_offset_f64(&transcript_key)
        .expect("scroll offset after Back")
        .1;
    assert!(
        (after - before).abs() < 0.5,
        "chat scroll should survive the full-page round trip: before={before} after={after}"
    );

    rt.pointer_leave();
    rt.settle_all();
    rt.update(|state, _tx| state.toggle_settings());
    rt.frame(1.0 / 60.0);
    assert!(rt.find("settings-panel").is_some());
    assert!(
        !rt.animating,
        "opening settings should not fade the retained chat"
    );
    let settings_inert = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer"))
        .expect("chat stays mounted behind settings")
        .inert;
    assert!(settings_inert, "chat should be inert behind settings");
    rt.update(|state, _tx| state.close_settings());
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.settings_open);
    assert!(rt.find("settings-panel").is_none());
    assert!(!rt.animating, "returning from settings must not fade");
    let after_settings = rt
        .scroll_offset_f64(&transcript_key)
        .expect("scroll offset after settings")
        .1;
    assert!(
        (after_settings - before).abs() < 0.5,
        "chat scroll should survive settings too: before={before} after={after_settings}"
    );
}

#[test]
fn reference_chips_open_local_files_and_feature_notices_render() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.load_history(&[
        hermes_protocol::TranscriptMessage {
            role: "system".to_owned(),
            content: Some(json!("slash:/usage\nTokens\n[||||      ]")),
            ..Default::default()
        },
        hermes_protocol::TranscriptMessage {
            role: "user".to_owned(),
            content: Some(json!("Message from 🤖 researcher (@res): please verify")),
            ..Default::default()
        },
        hermes_protocol::TranscriptMessage {
            role: "user".to_owned(),
            content: Some(json!("retry me")),
            ..Default::default()
        },
        hermes_protocol::TranscriptMessage {
            role: "assistant".to_owned(),
            display_kind: Some("failed_turn".to_owned()),
            content: Some(json!(
                "Your request was not processed. Send it again if you still want me to carry it out."
            )),
            display_metadata: Some(json!({"error": "upstream timeout", "error_surface": {"code": "timeout", "message": "Timed out"}})),
            ..Default::default()
        },
    ]);
    state
        .timeline
        .add_user_message("Open @file:/tmp/notes.txt and @session:demo-rust", None);
    let mut rt = runtime(state, true);
    // The local file reference is a link that opens through the default handler.
    rt.click_by_role("link", "/tmp/notes.txt");
    rt.frame(1.0 / 60.0);
    let requests = rt.take_path_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, std::path::PathBuf::from("/tmp/notes.txt"));
    // Machine rows and the failed-turn retry action are present.
    assert!(rt.find_by_role("button", "Send it again").is_ok());
}

#[test]
fn embedded_images_in_messages_and_markdown_previews_render() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.load_history(&[
        hermes_protocol::TranscriptMessage {
            role: "user".to_owned(),
            content: Some(json!(
                "hello @file:/tmp/a.txt\n--- Attached Context ---\n@file:/tmp/b.txt"
            )),
            ..Default::default()
        },
        hermes_protocol::TranscriptMessage {
            role: "assistant".to_owned(),
            content: Some(json!(
                "<think>hidden chain</think>Answer $x^2$ [1]\n\n::preview{file=\"/tmp/notes.md\"}\n\n## Sources\n\n[1] https://example.test/a"
            )),
            ..Default::default()
        },
    ]);
    let rt = runtime(state, true);
    assert!(rt.find("transcript-column").is_some());
    let rendered = rt.elements();
    assert!(!rendered.is_empty());
}

#[test]
fn streaming_unmatched_backtick_does_not_freeze_session_switch() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": "Working on `unfinished code and [1] citation"}),
    ));
    let mut rt = runtime(state, true);
    click(&mut rt, "session-row-1");
    assert_eq!(rt.state.selected.as_deref(), Some("demo-audit"));
}

#[test]
fn changelog_is_visible_after_update_and_from_the_update_banner() {
    use crate::updater::{UpdatePhase, UpdateStatus};

    // The one-time post-update banner opens the embedded changelog in Settings › Updates.
    let mut state = State::demo_scene("empty");
    state.show_whats_new_banner = true;
    let mut rt = runtime(state, true);
    assert!(rt.find("whats-new-banner").is_some());
    click(&mut rt, "whats-new-open");
    assert!(rt.state.settings_open);
    assert_eq!(
        rt.state.settings_section,
        crate::state::SettingsSection::Updates
    );
    assert!(!rt.state.show_whats_new_banner);
    assert!(rt.find("settings-changelog").is_some());
    let current_body = format!("settings-changelog-body-{}", crate::updater::VERSION);
    assert!(rt.find(&current_body).is_some());

    // An available update exposes its own "What's new" entry too.
    let mut state = State::demo_scene("empty");
    state.updater.status = UpdateStatus {
        phase: UpdatePhase::Ready,
        version: Some("0.2.0".to_owned()),
        ..UpdateStatus::default()
    };
    let mut rt = runtime(state, true);
    assert!(rt.find("update-whats-new").is_some());
    click(&mut rt, "update-whats-new");
    assert!(rt.state.settings_open);
    assert_eq!(
        rt.state.settings_section,
        crate::state::SettingsSection::Updates
    );
    assert!(rt.find("settings-changelog-0.2.0").is_some());
    let current_block = format!("settings-changelog-{}", crate::updater::VERSION);
    assert!(rt.find(&current_block).is_some());
}

#[test]
fn sidebars_collapse_and_the_right_sidebar_shows_default_agent_info() {
    let mut rt = runtime(State::demo_scene("media"), true);
    assert!(rt.find("sidebar-shell").is_some());
    assert!(rt.find("right-sidebar-shell").is_none());
    assert!(rt.find("right-sidebar-toggle").is_some());

    click(&mut rt, "right-sidebar-toggle");
    assert!(rt.state.right_sidebar_open());
    assert!(rt.find("right-sidebar-shell").is_some());
    assert!(rt.find("right-sidebar-agent").is_some());
    assert!(rt.find("right-sidebar-agent-avatar").is_some());
    assert!(rt.find("right-sidebar-agent-name").is_some());
    assert!(rt.find("right-sidebar-agent-status").is_some());
    assert!(rt.find("right-sidebar-agent-description").is_some());
    assert!(rt.find("right-sidebar-tab-0").is_some());
    assert!(rt.find("right-sidebar-tab-close-0").is_none());

    click(&mut rt, "right-sidebar-close");
    assert!(!rt.state.right_sidebar_open());
    assert!(rt.find("right-sidebar-shell").is_none());

    click(&mut rt, "left-sidebar-toggle");
    assert!(!rt.state.left_sidebar_open());
    assert!(rt.find("sidebar-shell").is_none());
    assert!(rt.find("sidebar-resize-handle").is_none());
    assert!(rt.find("transcript-column").is_some());
    click(&mut rt, "left-sidebar-toggle");
    assert!(rt.state.left_sidebar_open());
    assert!(rt.find("sidebar-shell").is_some());
    assert!(rt.find("sidebar-resize-handle").is_some());
}

#[test]
fn right_sidebar_shows_session_usage_and_context() {
    let mut state = State::demo_scene("empty");
    state.session_usage = Some(
        serde_json::from_value(json!({
            "model": "hermes-demo",
            "input": 1200,
            "output": 345,
            "total": 1545,
            "calls": 7,
            "context_used": 1900,
            "context_max": 8000,
            "context_percent": 24,
            "cost_usd": 0.0123,
            "cache_hit_pct": 42,
            "avg_latency_s": 1.25
        }))
        .unwrap(),
    );
    state.session_stats = Some(
        serde_json::from_value(json!({
            "input_tokens": 1200,
            "output_tokens": 345,
            "total_tokens": 1545,
            "api_calls": 7,
            "model": "hermes-demo",
            "provider": "demo-provider"
        }))
        .unwrap(),
    );
    state.session_context = Some(
        serde_json::from_value(json!({
            "categories": [
                {"color": "#ffbf00", "id": "system", "label": "System", "tokens": 500},
                {"color": "#6fcf8b", "id": "messages", "label": "Messages", "tokens": 1100}
            ],
            "context_max": 8000,
            "context_percent": 24,
            "context_used": 1900,
            "estimated_total": 1600,
            "context_estimated": true,
            "context_source": "gateway",
            "model": "hermes-demo",
            "context_files": [
                {"label": "README.md", "path": "README.md", "chars": 400, "est_tokens": 100, "loaded": true, "status": "loaded"}
            ]
        }))
        .unwrap(),
    );
    state.toggle_right_sidebar();
    let mut rt = runtime(state, true);
    for key in [
        "right-sidebar-insights",
        "right-sidebar-refresh-insights",
        "right-sidebar-usage",
        "right-sidebar-usage-tokens",
        "right-sidebar-context",
        "context-category-system",
        "context-category-messages",
        "context-file-0",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "right-sidebar-refresh-insights");
    assert!(rt.find("right-sidebar-insights").is_some());
    assert!(rt.find("right-sidebar-usage").is_some());
    assert!(rt.find("right-sidebar-context").is_some());
}

#[test]
fn right_sidebar_shows_subagents_controls_and_rollbacks() {
    let mut state = State::demo_scene("empty");
    state.subagents = Some(
        serde_json::from_value(json!({
            "subagents": [
                {
                    "subagent_id": "sa-1",
                    "goal": "Research",
                    "status": "running",
                    "model": "hermes-demo",
                    "tool_count": 2,
                    "accepting_steer": true
                }
            ],
            "delegations": [],
            "outcomes": []
        }))
        .unwrap(),
    );
    state.session_control = Some(
        serde_json::from_value(json!({
            "goal": {
                "title": "Ship HER-90",
                "status": "active",
                "turns_used": 2,
                "max_turns": 10,
                "subgoals": ["tests pass"]
            },
            "loop": {
                "prompt": "Check the build",
                "status": "running",
                "mode": "fixed",
                "interval_seconds": 30,
                "ticks_fired": 3,
                "max_ticks": 5
            },
            "heartbeat": {
                "prompt": "Ping",
                "status": "active",
                "interval_seconds": 60,
                "fire_count": 1
            },
            "revision": "r1",
            "updated_at": 0.0
        }))
        .unwrap(),
    );
    state.rollbacks = Some(
        serde_json::from_value(json!({
            "enabled": true,
            "checkpoints": [
                {"hash": "abc123", "timestamp": "2026-12-25T10:00:00Z", "message": "before edit"}
            ]
        }))
        .unwrap(),
    );
    state.toggle_right_sidebar();
    let mut rt = runtime(state, true);
    for key in [
        "right-sidebar-subagents",
        "right-sidebar-refresh-subagents",
        "subagent-row-sa-1",
        "subagent-tail-sa-1",
        "subagent-interrupt-sa-1",
        "subagent-steer-input-sa-1",
        "subagent-steer-sa-1",
        "right-sidebar-control",
        "right-sidebar-refresh-control",
        "control-goal-pause",
        "control-loop-pause",
        "control-heartbeat-pause",
        "right-sidebar-rollbacks",
        "right-sidebar-session-diff",
        "workspace-move-input",
        "workspace-move-submit",
        "rollback-row-abc123",
        "rollback-diff-abc123",
        "rollback-restore-abc123",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }

    rt.update(|s, tx| {
        s.subagent_steer_draft_mut("sa-1").text = "focus on tests".to_owned();
        s.workspace_move_draft = rune::TextEdit::new("/repo/app");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    scroll_right_sidebar_to(&mut rt, "subagent-steer-sa-1");
    click(&mut rt, "subagent-steer-sa-1");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("steer queued for sa-1")),
        "unexpected note: {:?}",
        rt.state.note
    );
    scroll_right_sidebar_to(&mut rt, "right-sidebar-session-diff");
    click(&mut rt, "right-sidebar-session-diff");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("workspace diff"))
    );
    assert!(rt.find("rollback-session-diff-view").is_some());
    assert!(rt.find("rollback-session-diff-line-0").is_some());
    scroll_right_sidebar_to(&mut rt, "workspace-move-submit");
    click(&mut rt, "workspace-move-submit");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("workspace moved to /repo/app")),
        "unexpected note: {:?}",
        rt.state.note
    );

    scroll_right_sidebar_to(&mut rt, "subagent-tail-sa-1");
    click(&mut rt, "subagent-tail-sa-1");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("no live subagent"))
    );

    scroll_right_sidebar_to(&mut rt, "subagent-interrupt-sa-1");
    click(&mut rt, "subagent-interrupt-sa-1");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("interrupted subagent"))
    );

    scroll_right_sidebar_to(&mut rt, "control-goal-pause");
    click(&mut rt, "control-goal-pause");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("goal.pause"))
    );

    scroll_right_sidebar_to(&mut rt, "rollback-diff-abc123");
    click(&mut rt, "rollback-diff-abc123");
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("diff for checkpoint"))
    );

    scroll_right_sidebar_to(&mut rt, "rollback-restore-abc123");
    click(&mut rt, "rollback-restore-abc123");
    assert!(
        rt.state.confirm_rollback.is_some(),
        "Restore must ask for confirmation first"
    );
    assert!(rt.find("rollback-confirm-card").is_some());
    assert!(
        !rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("restored checkpoint")),
        "clicking Restore must not restore before confirmation"
    );
    scroll_right_sidebar_to(&mut rt, "rollback-confirm-restore");
    click(&mut rt, "rollback-confirm-restore");
    assert!(rt.state.confirm_rollback.is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("restored checkpoint"))
    );
}

#[test]
fn rollback_diff_viewer_colors_lines_in_dark_and_light_themes() {
    let dark_palette = crate::theme::palette(true);
    let rt = runtime(State::demo_scene("rollback-diff"), true);
    for key in [
        "right-sidebar-rollbacks",
        "rollback-diff-view",
        "rollback-diff-header",
        "rollback-diff-title",
        "rollback-diff-summary",
        "rollback-diff-stat",
        "rollback-diff-files",
        "rollback-diff-file-0",
        "rollback-diff-file-0-header",
        "rollback-diff-file-0-path",
        "rollback-diff-line-0",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let dark_text = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Checkpoint diff abc1234def",
        "1 file · +3 -2",
        "apps/desktop/src/state.rs",
        "+    let mode = \"after\";",
        "-    let mode = \"before\";",
    ] {
        assert!(
            dark_text.contains(expected),
            "missing `{expected}` in: {dark_text}"
        );
    }
    let by_text = |rt: &Runtime<State>, needle: &str| {
        rt.elements()
            .into_iter()
            .find(|element| {
                element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains(needle))
            })
            .unwrap_or_else(|| panic!("missing text `{needle}`"))
    };
    let added = by_text(&rt, "+    let mode = \"after\";");
    assert_eq!(added.text_color, Some(dark_palette.success));
    assert_eq!(added.fill, dark_palette.diff_add_bg);
    let removed = by_text(&rt, "-    let mode = \"before\";");
    assert_eq!(removed.text_color, Some(dark_palette.danger));
    assert_eq!(removed.fill, dark_palette.diff_del_bg);
    let file_header = by_text(&rt, "diff --git a/apps/desktop/src/state.rs");
    assert_eq!(file_header.text_color, Some(dark_palette.accent));
    assert_eq!(file_header.fill, dark_palette.code_header);
    let hunk = by_text(&rt, "@@ -1,5 +1,6 @@");
    assert_eq!(hunk.text_color, Some(dark_palette.syn_function));
    assert_eq!(hunk.fill, dark_palette.panel_alt);

    let light_palette = crate::theme::palette(false);
    let mut light_state = State::demo_scene("rollback-diff");
    light_state.appearance = Some(false);
    let light = runtime(light_state, false);
    let light_by_text = |needle: &str| {
        light
            .elements()
            .into_iter()
            .find(|element| {
                element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains(needle))
            })
            .unwrap_or_else(|| panic!("missing light text `{needle}`"))
    };
    let light_added = light_by_text("+    let mode = \"after\";");
    assert_eq!(light_added.text_color, Some(light_palette.success));
    assert_eq!(light_added.fill, light_palette.diff_add_bg);
    assert_ne!(light_added.fill, added.fill);
    let light_removed = light_by_text("-    let mode = \"before\";");
    assert_eq!(light_removed.text_color, Some(light_palette.danger));
    assert_eq!(light_removed.fill, light_palette.diff_del_bg);
    assert_ne!(light_removed.fill, removed.fill);
}

#[test]
fn rollback_diff_viewer_truncates_large_diffs_and_shows_explicit_states() {
    let mut large = State::demo_scene("rollback-diff");
    let mut raw = String::from("--- a/big.txt\n+++ b/big.txt\n@@ -1,400 +1,400 @@\n");
    for index in 0..400 {
        raw.push_str(&format!("+line {index}\n"));
    }
    large.rollback_diff =
        Some(serde_json::from_value(json!({"stat": "big.txt | 400 +++", "diff": raw})).unwrap());
    large.rollback_diff_hash = Some("big".to_owned());
    let rt = runtime(large, true);
    assert!(rt.find("rollback-diff-view").is_some());
    let truncated = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("rollback-diff-truncated"))
        .expect("truncation notice");
    assert!(
        truncated
            .text
            .as_deref()
            .is_some_and(|text| text.contains("first 320 lines")),
        "{:?}",
        truncated.text
    );
    assert!(rt.find("rollback-diff-line-319").is_some());
    assert!(rt.find("rollback-diff-line-320").is_none());
    let summary = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("rollback-diff-summary"))
        .and_then(|element| element.text)
        .unwrap_or_default();
    assert!(summary.contains("+317 -0"), "{summary}");

    let mut loading = State::demo_scene("rollback-diff");
    loading.rollback_diff = None;
    loading.rollback_diff_loading = true;
    loading.rollback_diff_hash = Some("abc123".to_owned());
    let loading_rt = runtime(loading, true);
    assert!(loading_rt.find("rollback-diff-loading").is_some());
    assert!(loading_rt.find("rollback-diff-view").is_none());

    let mut session_loading = State::demo_scene("rollback-diff");
    session_loading.rollback_diff = None;
    session_loading.rollback_diff_hash = None;
    session_loading.rollback_session_diff_loading = true;
    let session_loading_rt = runtime(session_loading, true);
    assert!(
        session_loading_rt
            .find("rollback-session-diff-loading")
            .is_some()
    );
    assert!(
        session_loading_rt
            .find("rollback-session-diff-view")
            .is_none()
    );

    let mut empty = State::demo_scene("rollback-diff");
    empty.rollback_diff = Some(serde_json::from_value(json!({"stat": "", "diff": ""})).unwrap());
    let empty_rt = runtime(empty, true);
    assert!(empty_rt.find("rollback-diff-empty").is_some());
    assert!(empty_rt.find("rollback-diff-view").is_none());

    let mut session_empty = State::demo_scene("rollback-diff");
    session_empty.rollback_diff = None;
    session_empty.rollback_session_diff = Some(
        serde_json::from_value(json!({"enabled": true, "empty": true, "success": true})).unwrap(),
    );
    let session_empty_rt = runtime(session_empty, true);
    assert!(
        session_empty_rt
            .find("rollback-session-diff-empty")
            .is_some()
    );

    let mut disabled = State::demo_scene("rollback-diff");
    disabled.rollback_diff = None;
    disabled.rollback_session_diff =
        Some(serde_json::from_value(json!({"enabled": false, "success": false})).unwrap());
    let disabled_rt = runtime(disabled, true);
    assert!(
        disabled_rt
            .find("rollback-session-diff-unavailable")
            .is_some()
    );

    let mut session_error = State::demo_scene("rollback-diff");
    session_error.rollback_diff = None;
    session_error.rollback_session_diff = Some(
        serde_json::from_value(
            json!({"enabled": true, "success": false, "error": "permission denied"}),
        )
        .unwrap(),
    );
    let error_rt = runtime(session_error, true);
    let error_element = error_rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("rollback-session-diff-error"))
        .expect("session diff error");
    assert!(
        error_element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Session diff failed: permission denied")),
        "{:?}",
        error_element.text
    );

    let mut rpc_error = State::demo_scene("rollback-diff");
    rpc_error.rollback_diff = None;
    rpc_error.rollback_error = Some("Could not diff checkpoint abc123: gateway refused".to_owned());
    let rpc_error_rt = runtime(rpc_error, true);
    let rpc_error_element = rpc_error_rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("right-sidebar-rollback-error"))
        .expect("rollback error");
    assert!(
        rpc_error_element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("gateway refused")),
        "{:?}",
        rpc_error_element.text
    );

    let mut cleared = State::demo_scene("rollback-diff");
    cleared.new_chat();
    let cleared_rt = runtime(cleared, true);
    assert!(cleared_rt.find("rollback-diff-view").is_none());
}

#[test]
fn rollback_cancel_escape_and_control_clear_require_confirmation() {
    let mut state = State::demo_scene("empty");
    state.session_control = Some(
        serde_json::from_value(json!({
            "goal": {
                "title": "Ship HER-94",
                "status": "active",
                "turns_used": 2,
                "max_turns": 10,
                "subgoals": ["tests pass"]
            },
            "loop": {
                "prompt": "Check the build",
                "status": "running",
                "mode": "fixed",
                "interval_seconds": 30,
                "ticks_fired": 3,
                "max_ticks": 5
            },
            "heartbeat": {
                "prompt": "Ping",
                "status": "active",
                "interval_seconds": 60,
                "fire_count": 1
            },
            "revision": "r1",
            "updated_at": 0.0
        }))
        .unwrap(),
    );
    state.rollbacks = Some(
        serde_json::from_value(json!({
            "enabled": true,
            "checkpoints": [
                {"hash": "abc123def456", "timestamp": "2026-12-25T10:00:00Z", "message": "before edit"}
            ]
        }))
        .unwrap(),
    );
    state.toggle_right_sidebar();
    let mut rt = runtime(state, true);

    // Restore opens a card; Cancel and Escape close it without any action.
    scroll_right_sidebar_to(&mut rt, "rollback-restore-abc123def456");
    click(&mut rt, "rollback-restore-abc123def456");
    assert!(rt.state.confirm_rollback.is_some());
    assert!(rt.find("rollback-confirm-card").is_some());
    assert!(rt.state.note.is_none());
    scroll_right_sidebar_to(&mut rt, "rollback-confirm-cancel");
    click(&mut rt, "rollback-confirm-cancel");
    assert!(rt.state.confirm_rollback.is_none());
    assert!(rt.state.note.is_none(), "Cancel must not restore");

    click(&mut rt, "rollback-restore-abc123def456");
    assert!(rt.state.confirm_rollback.is_some());
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.confirm_rollback.is_none());
    assert!(rt.state.note.is_none(), "Escape must not restore");

    // Destructive control actions are gated the same way.
    scroll_right_sidebar_to(&mut rt, "control-goal-clear");
    click(&mut rt, "control-goal-clear");
    assert_eq!(rt.state.confirm_control.as_deref(), Some("goal.clear"));
    assert!(
        rt.state.note.is_none(),
        "Clear must not run before confirmation"
    );
    click(&mut rt, "control-confirm-no");
    assert!(rt.state.confirm_control.is_none());
    assert!(rt.state.note.is_none(), "Cancel must not clear the goal");

    click(&mut rt, "control-goal-clear");
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.confirm_control.is_none());
    assert!(rt.state.note.is_none(), "Escape must not clear the goal");

    scroll_right_sidebar_to(&mut rt, "control-goal-clear");
    click(&mut rt, "control-goal-clear");
    scroll_right_sidebar_to(&mut rt, "control-confirm-yes");
    click(&mut rt, "control-confirm-yes");
    assert!(rt.state.confirm_control.is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .is_some_and(|note| note.contains("goal.clear"))
    );

    for (key, action) in [
        ("control-loop-stop", "loop.stop"),
        ("control-heartbeat-clear", "heartbeat.clear"),
    ] {
        rt.state.note = None;
        scroll_right_sidebar_to(&mut rt, key);
        click(&mut rt, key);
        assert_eq!(rt.state.confirm_control.as_deref(), Some(action));
        assert!(
            rt.state.note.is_none(),
            "clicking {key} must not run before confirmation"
        );
        scroll_right_sidebar_to(&mut rt, "control-confirm-no");
        click(&mut rt, "control-confirm-no");
        assert!(rt.state.confirm_control.is_none());
        assert!(
            rt.state.note.is_none(),
            "cancelling {key} must not run the action"
        );
    }
}

fn scroll_right_sidebar_to(rt: &mut Runtime<State>, key: &str) {
    let mut last_y: Option<i32> = None;
    let mut stable_inside = 0u8;
    for _ in 0..80 {
        let elements = rt.elements();
        let viewport = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("right-sidebar-content"))
            .map(|element| element.rect)
            .unwrap_or([926.0, 92.0, 314.0, 708.0]);
        let target = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.rect)
            .unwrap_or_else(|| panic!("element `{key}` was not found"));
        let center_y = target[1] + target[3] * 0.5;
        let top = viewport[1] + 24.0;
        let bottom = viewport[1] + viewport[3] - 24.0;
        let sample = (center_y * 10.0).round() as i32;
        if center_y >= top && center_y <= bottom {
            if last_y == Some(sample) {
                stable_inside += 1;
                if stable_inside >= 2 {
                    return;
                }
            } else {
                stable_inside = 0;
            }
            last_y = Some(sample);
            for _ in 0..2 {
                rt.frame(1.0 / 60.0);
            }
            continue;
        }
        if last_y == Some(sample) {
            // The scroll reached its edge; keep the rendered element for the caller's click.
            for _ in 0..6 {
                rt.frame(1.0 / 60.0);
            }
            return;
        }
        last_y = Some(sample);
        let delta = if center_y > bottom { -180.0 } else { 180.0 };
        rt.wheel(1100.0, 420.0, delta);
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
    }
    let found = rt.find(key);
    panic!("could not scroll `{key}` into view; center at {found:?}");
}

#[test]
fn settings_expose_keybindings_language_backup_plugins_and_billing() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    let mut rt = runtime(state, true);
    click(&mut rt, "settings-nav-keybindings");
    assert!(rt.find("settings-card-keybindings").is_some());
    click(&mut rt, "settings-notify-sound-off");
    assert!(!rt.state.notification_sound);

    click(&mut rt, "settings-nav-language");
    assert!(rt.find("settings-card-language-backup").is_some());
    click(&mut rt, "settings-locale-pl");
    assert_eq!(rt.state.locale, "pl");
    click(&mut rt, "settings-backup-encrypted-off");
    assert!(!rt.state.backup_encrypted);

    click(&mut rt, "settings-nav-plugins-billing");
    assert!(rt.find("settings-card-plugins-billing").is_some());
    click(&mut rt, "settings-plugins-off");
    assert!(!rt.state.plugins_enabled);
    click(&mut rt, "settings-usage-alerts-off");
    assert!(!rt.state.usage_alerts);
}

#[test]
fn settings_notifications_switches_and_send_test_button_render_states() {
    use crate::notifications::MockNotificationBackend;
    let mock = MockNotificationBackend::new();
    let mut state = State::demo_scene("empty");
    state.install_notification_backend_for_test(Box::new(mock.clone()));
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::KeybindingsNotifications);
    let mut rt = runtime_with_size(state, true, (1240.0, 2200.0));
    assert!(rt.find("settings-card-notifications").is_some());
    assert_eq!(
        element_text(&rt, "settings-notification-status"),
        "Available"
    );
    click(&mut rt, "settings-native-notifications-off");
    assert!(!rt.state.notification_state.prefs.enabled);
    click(&mut rt, "settings-notify-kind-approval-off");
    assert!(
        !rt.state
            .notification_prefs()
            .kind_enabled(crate::notifications::NotificationKind::Approval)
    );
    click(&mut rt, "settings-notification-test");
    assert_eq!(
        element_text(&rt, "settings-notification-test-result"),
        "Test notification sent."
    );
    assert_eq!(mock.posted().len(), 1);

    mock.set_unsupported();
    rt.update(|state, tx| {
        state.refresh_notification_availability();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(
        element_text(&rt, "settings-notification-status").contains("Unsupported"),
        "{}",
        element_text(&rt, "settings-notification-status")
    );
    click(&mut rt, "settings-notification-test");
    let result = element_text(&rt, "settings-notification-test-result");
    assert!(result.contains("unsupported"), "{result}");
    assert_eq!(mock.posted().len(), 1);

    mock.set_denied();
    rt.update(|state, tx| {
        state.refresh_notification_availability();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_text(&rt, "settings-notification-status").contains("Blocked"));
}

#[test]
fn chat_image_context_menu_adds_and_closes_sidebar_image_tab() {
    let mut rt = runtime(State::demo_scene("media"), true);
    let entry_id = rt.state.timeline.entries()[1].id.clone();
    let image_key = format!("entry-1-{entry_id}-b0-img");
    let (x, y) = rt.find(&image_key).expect("chat image");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);

    assert!(rt.find("image-context-menu").is_some());
    assert!(rt.find("image-menu-show-sidebar").is_some());
    click(&mut rt, "image-menu-show-sidebar");
    assert!(rt.state.right_sidebar_open());
    assert_eq!(rt.state.right_sidebar_tabs().len(), 2);
    assert_eq!(rt.state.right_sidebar_active(), 1);
    assert!(rt.find("image-context-menu").is_none());
    assert!(rt.find("right-sidebar-tab-1").is_some());
    assert!(rt.find("right-sidebar-tab-close-1").is_some());
    assert!(rt.find("right-sidebar-image-1").is_some());
    assert!(rt.find("right-sidebar-image-1-img").is_some());

    click(&mut rt, "right-sidebar-tab-0");
    assert_eq!(rt.state.right_sidebar_active(), 0);
    assert!(rt.find("right-sidebar-agent").is_some());
    click(&mut rt, "right-sidebar-tab-1");
    assert_eq!(rt.state.right_sidebar_active(), 1);
    assert!(rt.find("right-sidebar-image-1").is_some());
    click(&mut rt, "right-sidebar-tab-close-1");
    assert_eq!(rt.state.right_sidebar_tabs().len(), 1);
    assert_eq!(rt.state.right_sidebar_active(), 0);
    assert!(rt.find("right-sidebar-tab-close-1").is_none());
    assert!(rt.find("right-sidebar-agent").is_some());
    // Closing the tab leaves the sidebar itself open on the default Agent tab.
    assert!(rt.find("right-sidebar-shell").is_some());
}

#[test]
fn right_sidebar_resizes_by_dragging_and_images_fill_its_width() {
    let mut state = State::demo_scene("media");
    let image = "/home/wysota/.hermes/cache/scratch/cat.jpg";
    state.add_right_sidebar_image(image);
    let mut rt = runtime(state, true);
    let rect_of = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    };
    assert_eq!(crate::state::RIGHT_SIDEBAR_DEFAULT_WIDTH, 320.0);
    assert_eq!(rt.state.right_sidebar_width(), 320.0);
    assert!(rt.find_by_role("separator", "Resize right sidebar").is_ok());
    let shell = rect_of(&rt, "right-sidebar-shell");
    assert!((shell[2] - 320.0).abs() < 0.5);
    let image_before = rect_of(&rt, "right-sidebar-image-1-img");
    let expected_before = 320.0 - 6.0 - 2.0 * 12.0 - 2.0 * 4.0;
    assert!(
        (image_before[2] - expected_before).abs() < 1.0,
        "image should fill the sidebar inner width, got {image_before:?}"
    );
    let ratio_before = image_before[3] / image_before[2];
    assert!(
        (ratio_before - 0.625).abs() < 0.02,
        "expected intrinsic 640×400 aspect, got {ratio_before}"
    );

    // Drag the divider left to widen the right sidebar; the image scales with it.
    let handle = rect_of(&rt, "right-sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_move(hx, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.cursor(), Cursor::ResizeColumn);
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx - 100.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx - 100.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.right_sidebar_width(), 420.0);
    let shell = rect_of(&rt, "right-sidebar-shell");
    assert!((shell[2] - 420.0).abs() < 0.5);
    let image_after = rect_of(&rt, "right-sidebar-image-1-img");
    let expected_after = 420.0 - 6.0 - 2.0 * 12.0 - 2.0 * 4.0;
    assert!(
        (image_after[2] - expected_after).abs() < 1.0,
        "image should track the resized width, got {image_after:?}"
    );
    assert!(image_after[2] > image_before[2] + 90.0);
    assert!((image_after[3] / image_after[2] - ratio_before).abs() < 0.005);

    // With the left sidebar open the main column's minimum width (400) caps the right sidebar
    // at 1240 - 272 - 400 = 568, which is well beyond the old 480 limit.
    let handle = rect_of(&rt, "right-sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx - 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx - 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    let capped = 1240.0 - 272.0 - crate::state::MIN_MAIN_CHAT_WIDTH;
    assert_eq!(rt.state.right_sidebar_width(), capped);
    assert!((rect_of(&rt, "right-sidebar-shell")[2] - capped).abs() < 0.5);
    assert!((rect_of(&rt, "main")[2] - crate::state::MIN_MAIN_CHAT_WIDTH).abs() < 1.0);
    let image_capped = rect_of(&rt, "right-sidebar-image-1-img");
    assert!((image_capped[3] / image_capped[2] - ratio_before).abs() < 0.005);

    // Collapsing the left sidebar frees room: the main column still dictates the upper bound.
    click(&mut rt, "left-sidebar-toggle");
    let handle = rect_of(&rt, "right-sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx - 200.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx - 200.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.right_sidebar_width(), 768.0);
    assert!((rect_of(&rt, "right-sidebar-shell")[2] - 768.0).abs() < 0.5);
    assert!(
        (rect_of(&rt, "right-sidebar-image-1-img")[2] - (768.0 - 6.0 - 24.0 - 8.0)).abs() < 1.0
    );
    let main_left = rect_of(&rt, "main")[0];
    let main_width = rect_of(&rt, "main")[2];
    assert!((main_left - 0.0).abs() < 0.5);
    assert!((main_width - 472.0).abs() < 1.0);

    // Dragging to either extreme respects the main-chat minimum and the sidebar minimum.
    let handle = rect_of(&rt, "right-sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx - 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx - 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.right_sidebar_width(),
        1240.0 - crate::state::MIN_MAIN_CHAT_WIDTH
    );
    assert!((rect_of(&rt, "main")[2] - crate::state::MIN_MAIN_CHAT_WIDTH).abs() < 1.0);

    let handle = rect_of(&rt, "right-sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx + 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx + 1_000.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.right_sidebar_width(),
        crate::state::RIGHT_SIDEBAR_MIN_WIDTH
    );
    assert!(
        (rect_of(&rt, "right-sidebar-shell")[2] - crate::state::RIGHT_SIDEBAR_MIN_WIDTH).abs()
            < 0.5
    );
}

#[test]
fn right_sidebar_keeps_minimum_width_and_saved_width_in_narrow_windows() {
    let rect_of = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    };

    // 900px: left sidebar + main minimum leaves < 240px, so the right sidebar overlays at its
    // minimum width and dragging must not overwrite the saved width.
    let mut state = State::demo_scene("empty");
    state.toggle_right_sidebar();
    assert!(state.set_right_sidebar_width(450.0));
    let mut rt = runtime_with_size(state, true, (900.0, 800.0));
    assert_eq!(rt.state.right_sidebar_width(), 450.0);
    assert!(rt.find("right-sidebar-shell").is_some());
    let shell = rect_of(&rt, "right-sidebar-shell");
    assert!(
        shell[2] >= crate::state::RIGHT_SIDEBAR_MIN_WIDTH - 0.5,
        "right sidebar must not be narrower than minimum: {shell:?}"
    );
    let handle = rect_of(&rt, "right-sidebar-resize-handle");
    let hx = handle[0] + handle[2] * 0.5;
    let hy = handle[1] + handle[3] * 0.5;
    rt.pointer_move(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(hx, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hx - 120.0, hy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx - 120.0, hy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.right_sidebar_width(),
        450.0,
        "dragging in a too-narrow window must not change the saved width"
    );

    // 1100px: there is room for the minimum, the rendered sidebar is capped by the available
    // width but the stored width remains untouched.
    let mut state = State::demo_scene("empty");
    state.toggle_right_sidebar();
    assert!(state.set_right_sidebar_width(450.0));
    let rt = runtime_with_size(state, true, (1100.0, 800.0));
    let shell = rect_of(&rt, "right-sidebar-shell");
    assert!(
        shell[2] >= crate::state::RIGHT_SIDEBAR_MIN_WIDTH - 0.5,
        "right sidebar must stay visible: {shell:?}"
    );
    assert!(
        shell[2] <= 450.0 + 0.5,
        "right sidebar must fit available space: {shell:?}"
    );
    assert_eq!(rt.state.right_sidebar_width(), 450.0);
}

#[test]
fn reauth_scene_shows_expired_session_notice_and_sign_in_form() {
    let rt = runtime(State::demo_scene("reauth"), true);
    assert!(rt.find("signin-card").is_some());
    assert!(rt.find("signin-reauth").is_some());
    assert!(rt.find("signin-username").is_some());
    assert!(rt.find("signin-password").is_some());
    assert!(rt.find("signin-submit").is_some());
}

#[test]
fn settings_connection_masks_header_values_in_ui_and_accessibility_tree() {
    use std::collections::BTreeMap;
    let mut headers = BTreeMap::new();
    headers.insert("CF-Access-Client-Id".to_owned(), "cf-id-value".to_owned());
    headers.insert(
        "CF-Access-Client-Secret".to_owned(),
        "cf-secret-value".to_owned(),
    );
    let mut state = State::new(
        Endpoint::Remote {
            url: "https://gw.example".to_owned(),
            token: None,
            headers,
        },
        None,
    );
    state.toggle_settings();
    state.set_settings_section(crate::state::SettingsSection::Connection);
    let rt = runtime(state, true);
    assert!(rt.find("settings-headers").is_some());
    for element in rt.elements() {
        for content in [
            element.text.as_deref(),
            element.label.as_deref(),
            element.accessible_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                !content.contains("cf-secret-value") && !content.contains("cf-id-value"),
                "header value leaked into UI/accessibility: {content}"
            );
        }
    }
}

#[test]
fn settings_connection_exposes_request_header_editor() {
    let mut state = State::demo_scene("settings");
    state.set_settings_section(crate::state::SettingsSection::Connection);
    let rt = runtime(state, true);
    assert!(rt.find("settings-headers").is_some());
    assert!(rt.find("settings-apply-headers").is_some());
}

#[test]
fn completion_enter_on_exact_command_sends_it_instead_of_rewriting() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("/help");
    state.draft.set_caret(5);
    state.refresh_completions();
    assert!(state.completion.open);
    assert!(state.completion_selected_matches_token());
    let mut rt = runtime(state, true);
    click(&mut rt, "composer");
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.completion.open);
    assert!(rt.state.draft.text.is_empty(), "exact command should send");
    assert!(
        rt.state.note.as_deref().unwrap_or("").contains("Commands:"),
        "Enter should execute /help, note was {:?}",
        rt.state.note
    );
}

#[test]
fn completion_slash_popover_opens_and_accepts_on_click() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("/he");
    state.draft.set_caret(3);
    state.refresh_completions();
    let mut rt = runtime(state, true);
    assert!(rt.state.completion.open);
    assert_eq!(
        rt.state.completion.trigger,
        Some(crate::state::CompletionTrigger::Slash)
    );
    assert!(rt.find("completion-popover").is_some());
    assert!(rt.find("completion-title").is_some());
    assert!(rt.find("completion-item-0").is_some());
    click(&mut rt, "completion-item-0");
    assert_eq!(rt.state.draft.text, "/help");
    assert!(!rt.state.completion.open);
    assert!(rt.find("completion-popover").is_none());
    assert!(rt.state.timeline.is_empty());
}

#[test]
fn completion_keyboard_navigation_accept_and_escape() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("/");
    state.draft.set_caret(1);
    state.refresh_completions();
    let mut rt = runtime(state, true);
    assert!(rt.state.completion.items.len() >= 3);
    click(&mut rt, "composer");

    let key = |key: Key| KeyEvent {
        key,
        mods: Mods::default(),
    };
    rt.key(key(Key::Down));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.completion.selected, 1);
    rt.key(key(Key::Up));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.completion.selected, 0);
    rt.key(key(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.completion.open);
    assert!(rt.find("completion-popover").is_none());

    // Reopen with a debounced edit and accept with Tab or Enter without sending.
    for accept in [Key::Tab, Key::Enter] {
        let mut state = State::demo_scene("empty");
        state.draft = rune::TextEdit::new("/he");
        state.draft.set_caret(3);
        state.refresh_completions();
        let mut rt = runtime(state, true);
        click(&mut rt, "composer");
        rt.key(key(accept));
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.draft.text, "/help");
        assert!(!rt.state.completion.open);
        assert!(rt.state.timeline.is_empty());
    }
}

#[test]
fn completion_opens_while_typing_and_ctrl_j_closes_it() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    click(&mut rt, "composer");
    for ch in ['/', 'h', 'e'] {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.draft.text, "/he");
    assert!(rt.state.completion.open);
    assert!(rt.find("completion-popover").is_some());
    assert_eq!(rt.state.completion.items[0].text, "/help");

    rt.key(KeyEvent {
        key: Key::Text("j".to_owned()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "/he\n");
    assert!(!rt.state.completion.open);
    assert!(rt.find("completion-popover").is_none());
}

#[test]
fn completion_at_popover_accepts_reference() {
    let mut state = State::demo_scene("empty");
    state.draft = rune::TextEdit::new("see @fi");
    state.draft.set_caret(state.draft.text.len());
    state.refresh_completions();
    let mut rt = runtime(state, true);
    assert_eq!(
        rt.state.completion.trigger,
        Some(crate::state::CompletionTrigger::At)
    );
    assert!(rt.find("completion-popover").is_some());
    assert!(rt.find("completion-title").is_some());
    click(&mut rt, "completion-item-0");
    assert_eq!(rt.state.draft.text, "see @file:src/main.rs");
}

#[test]
fn completion_up_on_empty_composer_opens_history() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    click(&mut rt, "composer");
    assert!(!rt.state.completion.open);
    rt.key(KeyEvent {
        key: Key::Up,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.completion.open);
    assert_eq!(
        rt.state.completion.trigger,
        Some(crate::state::CompletionTrigger::History)
    );
    assert!(rt.find("completion-popover").is_some());
    assert!(rt.find("completion-item-0").is_some());
    rt.key(KeyEvent {
        key: Key::Tab,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.draft.text, "Summarize today's sessions");
    assert!(!rt.state.completion.open);
}

#[test]
fn completion_popover_renders_loading_error_and_empty_states() {
    use crate::state::CompletionTrigger;

    let mut state = State::demo_scene("empty");
    state.completion.open = true;
    state.completion.trigger = Some(CompletionTrigger::Slash);
    state.completion.loading = true;
    let mut rt = runtime(state, true);
    assert!(rt.find("completion-popover").is_some());
    assert!(rt.find("completion-loading").is_some());

    rt.update(|s, tx| {
        s.completion.loading = false;
        s.completion.error = Some("boom".to_owned());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("completion-error").is_some());

    rt.update(|s, tx| {
        s.completion.error = None;
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("completion-empty").is_some());
}

#[test]
fn transcript_search_bar_counts_navigates_highlights_and_closes() {
    let mut state = State::demo_scene("empty");
    state.timeline.add_user_message("Hello Rune", None);
    state.timeline.push_notice("HELLO notice");
    state.open_transcript_search();
    state.transcript_search = rune::TextEdit::new("hello");
    state.transcript_search_changed();
    let mut rt = runtime(state, true);

    assert!(rt.find("transcript-search-bar").is_some());
    assert!(rt.find("transcript-search-input").is_some());
    assert!(rt.find("transcript-search-count").is_some());
    assert_eq!(rt.state.transcript_search_hits, vec![0, 1]);
    assert_eq!(rt.state.transcript_search_index, 0);
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("transcript-search-count"))
            .and_then(|element| element.text),
        Some("1/2".to_owned())
    );
    assert!(rt.find("transcript-search-hit-0").is_some());
    assert!(rt.find("transcript-search-hit-1").is_some());

    click(&mut rt, "transcript-search-next");
    assert_eq!(rt.state.transcript_search_index, 1);
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("transcript-search-count"))
            .and_then(|element| element.text),
        Some("2/2".to_owned())
    );

    click(&mut rt, "transcript-search-prev");
    assert_eq!(rt.state.transcript_search_index, 0);

    click(&mut rt, "transcript-search-close");
    assert!(!rt.state.transcript_search_open);
    assert!(rt.find("transcript-search-bar").is_none());
}

#[test]
fn ctrl_f_opens_transcript_search_and_escape_closes_it() {
    let mut rt = runtime(State::demo_scene("empty"), true);
    rt.on_key = Some(crate::on_key);
    click(&mut rt, "composer");
    rt.key(KeyEvent {
        key: Key::Command('f'),
        mods: Mods {
            ctrl: true,
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.transcript_search_open);
    assert!(rt.find("transcript-search-bar").is_some());

    rt.key(KeyEvent {
        key: Key::Text("h".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.transcript_search.text, "h");

    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.transcript_search_open);
    assert!(rt.find("transcript-search-bar").is_none());

    click(&mut rt, "left-sidebar-toggle");
    rt.key(KeyEvent {
        key: Key::Command('f'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.transcript_search_open);
    assert!(rt.find("transcript-search-bar").is_some());
}

#[test]
fn sidebar_search_loading_and_error_rows_render() {
    let mut state = State::demo_scene("demo");
    state.session_search_loading = true;
    let mut rt = runtime(state, true);
    assert!(rt.find("session-search-loading").is_some());
    assert!(rt.find("session-search-error").is_none());

    rt.update(|s, tx| {
        s.session_search_loading = false;
        s.session_search_error = Some("boom".to_owned());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("session-search-loading").is_none());
    assert!(rt.find("session-search-error").is_some());
}

#[test]
fn session_menu_exposes_export_and_copy_transcript_actions() {
    let mut rt = runtime(State::demo_scene("session-menu"), true);
    assert!(rt.find("session-menu-popup").is_some());
    assert!(rt.find("session-menu-copy-transcript").is_some());
    assert!(rt.find("session-menu-export").is_some());
    click(&mut rt, "session-menu-copy-transcript");
    assert!(rt.find("session-menu-popup").is_none());
    assert!(rt.state.selected.is_some());
}

fn queued_test_admission(
    admission_id: &str,
    text: &str,
    status: &str,
    controls: Vec<&str>,
) -> QueuedAdmission {
    QueuedAdmission {
        admission_id: admission_id.to_owned(),
        input_id: format!("input-{admission_id}"),
        text: text.to_owned(),
        status: status.to_owned(),
        execution_generation: (status == "unknown").then_some(4),
        sequence: Some(1),
        controls: controls.into_iter().map(str::to_owned).collect(),
        steering: false,
        automation: false,
        detached_hold: None,
        display_kind: None,
    }
}

#[test]
fn queue_panel_renders_rows_and_actions() {
    let mut state = State::demo_scene("empty");
    state.queue_held = true;
    let mut unknown = queued_test_admission("u1", "Lost words", "unknown", vec![]);
    unknown.detached_hold = Some(DetachedHold {
        first_detected_at: 1.0,
        check_deadline_at: 2.0,
        remaining_s: 5.0,
    });
    state.queued_admissions = vec![
        queued_test_admission("q1", "First follow-up", "queued", vec!["replace"]),
        unknown,
    ];
    let mut rt = runtime(state, true);
    for key in [
        "queue-panel",
        "queue-count",
        "queue-paused",
        "queue-resume",
        "queue-row-q1",
        "queue-row-u1",
        "queue-edit-q1",
        "queue-delete-q1",
        "queue-recover-q1",
        "queue-refresh-q1",
        "queue-lost-u1",
        "queue-hold-u1",
        "queue-delete-u1",
        "queue-recheck-u1",
        "queue-recover-u1",
        "queue-refresh-u1",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }

    click(&mut rt, "queue-recover-u1");
    assert_eq!(rt.state.draft.text, "Lost words");

    click(&mut rt, "queue-recheck-u1");
    assert!(rt.state.note.as_deref().unwrap_or("").contains("alive"));
    assert!(rt.find("queue-row-u1").is_some());

    click(&mut rt, "queue-resume");
    assert!(!rt.state.queue_held);

    click(&mut rt, "queue-delete-q1");
    assert!(rt.state.queued_admission("q1").is_none());
    assert!(rt.find("queue-row-q1").is_none());
    assert!(rt.find("queue-row-u1").is_some());

    click(&mut rt, "queue-delete-u1");
    assert!(rt.state.queued_admission("u1").is_none());
    assert!(rt.find("queue-row-u1").is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("acknowledged")
    );
    assert!(rt.find("queue-panel").is_none());
}

#[test]
fn queue_edit_save_and_cancel() {
    let mut state = State::demo_scene("empty");
    state.queued_admissions = vec![queued_test_admission(
        "q1",
        "Original",
        "queued",
        vec!["replace"],
    )];
    let mut rt = runtime(state, true);
    click(&mut rt, "queue-edit-q1");
    for key in [
        "queue-editor",
        "queue-edit-banner",
        "queue-edit-input",
        "queue-edit-save",
        "queue-edit-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(rt.state.queue_edit.is_some());

    click(&mut rt, "queue-edit-input");
    rt.key(KeyEvent {
        key: Key::Text("!".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .queue_edit
            .as_ref()
            .unwrap()
            .draft
            .text
            .contains('!')
    );

    rt.state.queue_edit.as_mut().unwrap().draft = rune::TextEdit::new("Edited queued");
    click(&mut rt, "queue-edit-save");
    assert!(rt.state.queue_edit.is_none());
    assert_eq!(
        rt.state.queued_admission("q1").unwrap().text,
        "Edited queued"
    );
    assert!(rt.state.note.as_deref().unwrap_or("").contains("updated"));
    assert!(rt.find("queue-editor").is_none());

    click(&mut rt, "queue-edit-q1");
    assert!(rt.state.queue_edit.is_some());
    assert!(rt.find("queue-editor").is_some());
    click(&mut rt, "queue-edit-cancel");
    assert!(rt.state.queue_edit.is_none());
    assert!(rt.find("queue-editor").is_none());
    assert!(rt.find("queue-row-q1").is_some());
}

#[test]
fn keycaps_show_shortcut_hints_in_composer_palette_and_settings() {
    // Composer footer: OpenCode-style keycaps with full labels, and compact symbols when chosen.
    let mut rt = runtime(State::demo_scene("empty"), true);
    let hints = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer-shortcut-hints"))
        .expect("composer shortcut hints");
    assert_eq!(hints.role, "status");
    assert!(
        hints.label.as_deref().unwrap_or("").contains("Enter sends"),
        "{:?}",
        hints.label
    );
    assert!(
        hints.label.as_deref().unwrap_or("").contains("Ctrl J"),
        "{:?}",
        hints.label
    );
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    for expected in ["ENTER", "send", "SHIFT", "CTRL", "newline"] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in {rendered}"
        );
    }

    // Command palette items and footer render keycaps instead of raw chord strings.
    rt.update(|state, tx| {
        assert!(state.open_command_palette());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let shortcut = rt
        .elements()
        .into_iter()
        .find(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("palette-shortcut-"))
        })
        .expect("palette shortcut keycaps");
    assert_eq!(shortcut.role, "group");
    assert!(
        shortcut.label.as_deref().unwrap_or("").contains("Ctrl"),
        "{:?}",
        shortcut.label
    );
    let scroll = rect_of(&rt, "palette-results-scroll");
    let shortcut_right = shortcut.rect[0] + shortcut.rect[2];
    assert!(
        shortcut_right <= scroll[0] + scroll[2] - 14.0,
        "palette shortcut must keep a right margin from the scrollbar: shortcut={:?} scroll={:?}",
        shortcut.rect,
        scroll
    );
    let footer = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("palette-footer-shortcuts"))
        .expect("palette footer keycaps");
    assert_eq!(footer.role, "status");
    assert!(
        footer
            .label
            .as_deref()
            .unwrap_or("")
            .contains("Up and Down")
    );
    rt.update(|state, tx| {
        state.close_command_palette();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);

    // Settings keybinding rows show keycaps and react to Compact vs Full.
    rt.update(|state, tx| {
        state.settings_open = true;
        state.settings_section = crate::state::SettingsSection::KeybindingsNotifications;
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let keys = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("keybinding-keys-new_chat"))
        .expect("settings shortcut keycaps");
    assert_eq!(
        keys.label.as_deref(),
        Some("Edit New chat shortcut: Ctrl N")
    );
    assert_eq!(keys.role, "button");
    click(&mut rt, "settings-keybindings-compact");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.compact_keybindings);
    let compact = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("keybinding-keys-new_chat"))
        .expect("compact settings shortcut keycaps");
    assert_eq!(
        compact.label.as_deref(),
        Some("Edit New chat shortcut: ⌃ N")
    );
    let compact_hints = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("composer-shortcut-hints"))
        .expect("compact composer hints");
    assert!(
        compact_hints.label.as_deref().unwrap_or("").contains('⌃'),
        "{:?}",
        compact_hints.label
    );
    // Light palette keeps keycaps visible too.
    let mut light_state = State::demo_scene("empty");
    light_state.appearance = Some(false);
    light_state.open_command_palette();
    let light = runtime(light_state, false);
    assert!(light.find("palette-footer-shortcuts").is_some());
    assert!(light.find("composer-shortcut-hints").is_some());
}

#[test]
fn keybinding_editor_uses_clickable_labels_and_inline_capture() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::KeybindingsNotifications;
    let mut rt = runtime_with_size(state, true, (1240.0, 2200.0));
    rt.on_key = Some(crate::on_key);
    assert!(rt.find("settings-card-keybindings").is_some());

    // Only the clickable shortcut label exists; Rebind/Reset/input/save buttons are gone.
    for absent in [
        "keybinding-edit-new_chat",
        "keybinding-reset-new_chat",
        "keybinding-draft-input",
        "keybinding-apply",
        "keybinding-cancel",
    ] {
        assert!(rt.find(absent).is_none(), "unexpected `{absent}`");
    }
    let trigger = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("keybinding-keys-new_chat"))
        .expect("clickable shortcut label");
    assert_eq!(trigger.role, "button");
    assert_eq!(
        trigger.label.as_deref(),
        Some("Edit New chat shortcut: Ctrl N")
    );

    // Clicking the label replaces it with Remove assignment + Press keys inline editor.
    click(&mut rt, "keybinding-keys-new_chat");
    assert_eq!(
        rt.state.keybinding_editing,
        Some(crate::keybindings::KeybindingAction::NewChat)
    );
    assert!(rt.find("keybinding-keys-new_chat").is_none());
    assert!(rt.find("keybinding-remove-new_chat").is_some());
    assert!(rt.find("keybinding-capture-new_chat").is_some());
    assert!(rt.find("keybinding-draft-input").is_none());
    assert!(rt.find("keybinding-apply").is_none());
    assert!(rt.find("keybinding-cancel").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(rendered.contains("Remove assignment"), "{rendered}");
    assert!(rendered.contains("Press keys"), "{rendered}");

    // Conflicts stay in capture and show an error; the old shortcut is untouched.
    press_key(&mut rt, rune::Key::Command('r'), rune::Mods::CMD);
    assert!(rt.find("keybinding-error").is_some());
    assert!(rt.find("keybinding-capture-new_chat").is_some());
    assert_eq!(
        rt.state
            .keybinding_chord(crate::keybindings::KeybindingAction::NewChat),
        "cmd+n"
    );

    // A valid chord assigns immediately and restores the idle label with keycaps.
    press_key(
        &mut rt,
        rune::Key::Command('n'),
        rune::Mods::CMD | rune::Mods::SHIFT,
    );
    assert!(rt.state.keybinding_editing.is_none());
    assert!(rt.find("keybinding-capture-new_chat").is_none());
    let updated = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("keybinding-keys-new_chat"))
        .expect("updated label");
    assert_eq!(
        updated.label.as_deref(),
        Some("Edit New chat shortcut: Ctrl Shift N")
    );
    assert_eq!(
        rt.state
            .keybinding_chord(crate::keybindings::KeybindingAction::NewChat),
        "cmd+shift+n"
    );
    assert!(rt.find("keybinding-status").is_some());
    assert!(rt.find("keybinding-error").is_none());

    // Remove assignment clears the binding, persists it, and the label stays clickable.
    click(&mut rt, "keybinding-keys-new_chat");
    click(&mut rt, "keybinding-remove-new_chat");
    assert!(rt.state.keybinding_editing.is_none());
    assert_eq!(
        rt.state
            .keybinding_chord(crate::keybindings::KeybindingAction::NewChat),
        ""
    );
    assert_eq!(
        rt.state
            .keybinding_shortcut(crate::keybindings::KeybindingAction::NewChat),
        None
    );
    let unbound = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("keybinding-keys-new_chat"))
        .expect("unbound label");
    assert_eq!(
        unbound.label.as_deref(),
        Some("Assign shortcut for New chat")
    );
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("Not assigned"))
    );
    assert!(
        rt.state
            .build_preferences_for_tests()
            .keybindings
            .get("new_chat")
            .is_some_and(String::is_empty)
    );
    // Global reset all remains available.
    assert!(rt.find("keybindings-reset-all").is_some());
    click(&mut rt, "keybindings-reset-all");
    assert_eq!(
        rt.state
            .keybinding_chord(crate::keybindings::KeybindingAction::NewChat),
        "cmd+n"
    );
}
#[test]
fn settings_backup_controls_export_an_encrypted_file() {
    let path =
        std::env::temp_dir().join(format!("hermes-rune-ui-backup-{}.hrb", std::process::id()));
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::LanguageBackup;
    state.backup_path_draft = rune::TextEdit::new(path.display().to_string());
    state.backup_passphrase_draft = rune::TextEdit::new("correct horse battery").secure();
    let mut rt = runtime(state, true);
    for key in [
        "settings-card-language-backup",
        "settings-backup-path",
        "settings-backup-passphrase",
        "settings-backup-new-passphrase",
        "settings-backup-export",
        "settings-backup-import",
        "settings-backup-rotate",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "settings-backup-export");
    assert!(rt.find("settings-backup-status").is_some());
    assert!(rt.state.backup_passphrase_draft.text.is_empty());
    assert!(path.is_file());
    let _ = std::fs::remove_file(path);
}

#[test]
fn settings_billing_and_system_pages_render_operational_modules() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Billing);
    let mut rt = runtime(state, true);
    assert!(rt.find("settings-nav-billing").is_some());
    assert!(rt.find("settings-card-billing").is_some());
    assert!(rt.find("billing-refresh").is_some());
    assert!(rt.find("billing-content").is_some());
    assert!(rt.find("usage-billing-panel").is_some());
    click(&mut rt, "billing-refresh");
    assert!(rt.find("billing-content").is_some());
    assert!(rt.find("usage-billing-panel").is_some());

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::System);
    let rt = runtime(state, true);
    assert!(rt.find("settings-nav-system").is_some());
    assert!(rt.find("settings-card-system").is_some());
    assert!(rt.find("system-refresh").is_some());
    assert!(rt.find("system-content").is_some());

    let mut loading = State::demo_scene("empty");
    loading.settings_open = true;
    loading.settings_section = crate::state::SettingsSection::Billing;
    loading.billing_loading = true;
    let rt = runtime(loading, true);
    assert!(rt.find("billing-loading").is_some());

    let mut failed = State::demo_scene("empty");
    failed.settings_open = true;
    failed.settings_section = crate::state::SettingsSection::System;
    failed.system_error = Some("gateway refused".to_owned());
    let rt = runtime(failed, true);
    assert!(rt.find("system-error").is_some());
}

#[test]
fn connection_dialog_adds_switches_and_deletes_without_showing_secrets() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::Connection;
    let mut rt = runtime_with_size(state, true, (1240.0, 3200.0));
    assert!(rt.find("settings-card-connections").is_some());
    assert!(rt.find("connection-empty").is_some());
    assert!(rt.find("connection-add").is_some());
    assert!(rt.find("connection-import").is_some());

    click(&mut rt, "connection-add");
    assert!(rt.find("connection-dialog").is_some());
    for key in [
        "connection-form-label",
        "connection-form-url",
        "connection-kind-local",
        "connection-kind-remote",
        "connection-auth-token",
        "connection-auth-password",
        "connection-auth-oauth",
        "connection-form-token",
        "connection-form-headers",
        "connection-form-profile",
        "connection-form-save",
        "connection-form-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    rt.state.connection_form_label = rune::TextEdit::new("Office Gateway");
    rt.state.connection_form_url = rune::TextEdit::new("https://office.example/hermes");
    rt.state.connection_form_token = rune::TextEdit::new("ui-secret-token").secure();
    rt.state.connection_form_headers = rune::TextEdit::new("X-Proxy: ui-secret-header").secure();
    rt.frame(1.0 / 60.0);
    click(&mut rt, "connection-form-save");
    assert!(
        !rt.state.connection_dialog_open,
        "form error: {:?}",
        rt.state.connection_form_error
    );
    assert!(rt.find("connection-dialog").is_none());
    assert!(rt.find("connection-switch-office-gateway").is_some());
    assert!(rt.find("connection-edit-office-gateway").is_some());
    assert!(rt.find("connection-delete-office-gateway").is_some());
    assert!(rt.find("connection-status").is_some());
    // Secrets never appear in any rendered UI text and the form was cleared.
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rendered.contains("ui-secret-token"));
    assert!(!rendered.contains("ui-secret-header"));
    assert!(rt.state.connection_form_token.text.is_empty());
    assert!(rt.state.connection_form_token.is_secure());

    click(&mut rt, "connection-switch-office-gateway");
    assert_eq!(
        rt.state.active_connection_id.as_deref(),
        Some("office-gateway")
    );
    match &rt.state.endpoint {
        hermes_protocol::Endpoint::Remote { token, headers, .. } => {
            assert_eq!(token.as_deref(), Some("ui-secret-token"));
            assert_eq!(
                headers.get("X-Proxy").map(String::as_str),
                Some("ui-secret-header")
            );
        }
        other => panic!("unexpected endpoint: {other:?}"),
    }

    click(&mut rt, "connection-edit-office-gateway");
    assert!(rt.find("connection-dialog").is_some());
    assert!(rt.state.connection_form_token.text.is_empty());
    assert!(rt.state.connection_form_token.is_secure());
    click(&mut rt, "connection-form-cancel");
    assert!(rt.find("connection-dialog").is_none());

    click(&mut rt, "connection-delete-office-gateway");
    assert!(rt.state.saved_connections.is_empty());
    assert!(rt.find("connection-empty").is_some());
}

#[test]
fn chat_diff_lines_are_classified_and_colored_by_the_theme() {
    use crate::diff::DiffLineKind;
    use crate::view::{chat_diff_has_changes, chat_diff_line_kind, chat_diff_line_style};

    assert_eq!(
        chat_diff_line_kind("--- a/src/lib.rs"),
        DiffLineKind::FileHeader
    );
    assert_eq!(
        chat_diff_line_kind("+++ b/src/lib.rs"),
        DiffLineKind::FileHeader
    );
    assert_eq!(chat_diff_line_kind("@@ -1 +1 @@"), DiffLineKind::HunkHeader);
    assert_eq!(chat_diff_line_kind("+let x = 1;"), DiffLineKind::Added);
    assert_eq!(chat_diff_line_kind("-let x = 0;"), DiffLineKind::Removed);
    assert_eq!(chat_diff_line_kind(" unchanged"), DiffLineKind::Context);

    // Only file headers and hunks: nothing changed, so the block stays plain code.
    assert!(!chat_diff_has_changes(
        "--- a/x\n+++ b/x\n@@ -1 +1 @@\n unchanged"
    ));
    assert!(chat_diff_has_changes(
        "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new"
    ));

    let p = crate::theme::palette(true);
    assert_eq!(
        chat_diff_line_style(DiffLineKind::Added, &p).0,
        p.diff_add_bg
    );
    assert_eq!(
        chat_diff_line_style(DiffLineKind::Removed, &p).0,
        p.diff_del_bg
    );
    assert_ne!(
        chat_diff_line_style(DiffLineKind::Added, &p).0,
        chat_diff_line_style(DiffLineKind::Removed, &p).0,
        "added and removed lines must be distinguishable"
    );
}

fn chat_message_keys(text: &str, dark: bool) -> Vec<String> {
    let mut state = State::demo_scene("empty");
    state.timeline = hermes_protocol::Timeline::new();
    state
        .timeline
        .apply_event(&hermes_protocol::GatewayEvent::new(
            "message.complete",
            None,
            json!({ "text": text }),
        ));
    let rt = runtime_with_size(state, dark, (1240.0, 1200.0));
    rt.elements()
        .iter()
        .filter_map(|element| element.key.clone())
        .collect()
}

#[test]
fn chat_code_block_diff_colors_changed_lines_and_keeps_plain_blocks_plain() {
    for dark in [true, false] {
        // A diff fence with changes gets one keyed row per line.
        let keys = chat_message_keys(
            "```diff\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old line\n+new line\n context\n```",
            dark,
        );
        let lines = keys.iter().filter(|key| key.contains("-line-")).count();
        assert_eq!(lines, 6, "every diff line is a row (dark={dark}): {keys:?}");

        // A diff fence without +/- lines stays a plain code block: no diff rows, still copyable.
        let keys = chat_message_keys("```diff\n context only\n more context\n```", dark);
        assert!(
            !keys.iter().any(|key| key.contains("-line-")),
            "no changed lines means plain code (dark={dark}): {keys:?}"
        );
        assert!(keys.iter().any(|key| key.ends_with("-copy")));

        // A non-diff fence with leading `+` text is not a diff.
        let keys = chat_message_keys("```text\n+ item one\n- item two\n```", dark);
        assert!(
            !keys.iter().any(|key| key.contains("-line-")),
            "only diff-labelled fences get the card (dark={dark}): {keys:?}"
        );
    }
}

#[test]
fn mermaid_fences_render_native_diagrams_or_code_fallback_and_html_stays_literal() {
    for dark in [true, false] {
        let mut state = State::demo_scene("empty");
        state.timeline = hermes_protocol::Timeline::new();
        state.timeline.apply_event(&hermes_protocol::GatewayEvent::new(
            "message.complete",
            None,
            json!({"text": "```mermaid\nflowchart TD\nSTART[\"Wyzwalacz: tick co 30 s,<br/>zmiana stanu encji, preset, tryb\"] --> READ[\"Odczyt każdego<br/>członka: temperatura\"]\nREAD --> SUP{\"Nastawa zmieniona<br/>w ostatnich 120 s?\"}\nSUP -- \"tak\" --> SETTLING[\"settling<br/>pomijany do końca karencji\"]\nSUP -- \"nie\" --> USABLE[\"Wyłączony / brak danych\"]\n```\n\n<img src=x onerror=alert(1)>\n\n<script>alert(2)</script>"}),
        ));
        let rt = runtime_with_size(state, dark, (1240.0, 1600.0));
        let keys: Vec<String> = rt
            .elements()
            .iter()
            .filter_map(|element| element.key.clone())
            .collect();
        assert!(
            keys.iter().any(|key| key.ends_with("-mermaid-diagram")),
            "valid mermaid should render with the native diagram renderer; keys={keys:?}"
        );
        assert!(
            !keys.iter().any(|key| key.ends_with("-mermaid-fallback")),
            "supported flowchart syntax (labels with -- text --> and <br/>) must not fall back"
        );
        let texts: Vec<String> = rt
            .elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect();
        let joined = texts.join("\n");
        assert!(joined.contains("<img src=x onerror=alert(1)>"));
        assert!(joined.contains("<script>alert(2)</script>"));
        // Unsupported type falls back to source code in a second diagram fence.
        let mut fallback_state = State::demo_scene("empty");
        fallback_state.timeline = hermes_protocol::Timeline::new();
        fallback_state
            .timeline
            .apply_event(&hermes_protocol::GatewayEvent::new(
                "message.complete",
                None,
                json!({"text": "```mermaid\nkanban\n  todo: nieobsługiwany typ\n```"}),
            ));
        let fallback = runtime(fallback_state, dark);
        let keys: Vec<String> = fallback
            .elements()
            .iter()
            .filter_map(|element| element.key.clone())
            .collect();
        assert!(keys.iter().any(|key| key.ends_with("-mermaid-fallback")));
        let texts: Vec<String> = fallback
            .elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect();
        assert!(texts.iter().any(|text| text.contains("kanban")));
    }
}

#[test]
fn keybinding_editor_captures_live_shortcuts_and_exposes_error_aria() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::KeybindingsNotifications;
    let mut rt = runtime_with_size(state, true, (1240.0, 2200.0));
    rt.on_key = Some(crate::on_key);
    click(&mut rt, "keybinding-keys-new_chat");
    assert_eq!(
        rt.state.keybinding_editing,
        Some(crate::keybindings::KeybindingAction::NewChat)
    );
    // A modifier-less capture shows an alert-role error without dispatching actions.
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("x".to_owned()),
        mods: rune::Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|element| {
            element.role == "alert"
                && element
                    .text
                    .as_deref()
                    .is_some_and(|text| text.contains("modifier"))
        }),
        "missing alert-role capture error"
    );
    assert!(rt.find("keybinding-capture-new_chat").is_some());
    // Valid chord applies immediately, closes capture and keeps the label keyboard accessible.
    press_key(
        &mut rt,
        rune::Key::Command('k'),
        rune::Mods::CMD | rune::Mods::ALT,
    );
    assert_eq!(
        rt.state
            .keybinding_chord(crate::keybindings::KeybindingAction::NewChat),
        "cmd+alt+k"
    );
    assert!(rt.state.keybinding_editing.is_none());
    assert!(rt.find("keybinding-keys-new_chat").is_some());
    assert!(rt.find("keybinding-capture-new_chat").is_none());
    // Escape cancels an open capture without changing the assigned chord.
    click(&mut rt, "keybinding-keys-new_chat");
    assert_eq!(
        rt.state.keybinding_editing,
        Some(crate::keybindings::KeybindingAction::NewChat),
        "second click should open capture"
    );
    assert!(rt.find("keybinding-capture-new_chat").is_some());
    press_key(&mut rt, rune::Key::Escape, rune::Mods::NONE);
    assert!(rt.state.keybinding_editing.is_none());
    assert_eq!(
        rt.state
            .keybinding_chord(crate::keybindings::KeybindingAction::NewChat),
        "cmd+alt+k"
    );
}
#[test]
fn mermaid_style_always_fits_wide_diagrams_inside_the_panel_width() {
    let source = "flowchart LR\n    A[\"Wejście z czujnika temperatury zewnętrznej\"] --> B[\"Odczyt bieżącej temperatury i nastawy\"]\n    B --> C[\"Sprawdzenie histerezy i okna czasowego\"]\n    C --> D[\"Decyzja o załączeniu przekaźnika pieca\"]\n    D --> E[\"Zapis stanu i wysłanie zdarzenia do panelu\"]\n    E --> F[\"Kolejny tick harmonogramu po 30 sekundach\"]\n    F --> G[\"Kontrola diagnostyki i watchdog\"]";
    for dark in [true, false] {
        let mut palette = crate::theme::palette(dark);
        palette.max_diagram_width = 500.0;
        let style = crate::view::mermaid_style(dark, &palette);
        let svg = rune_mermaid::try_render_svg(source, &style).expect("wide diagram renders");
        let width = svg
            .split("width=\"")
            .nth(1)
            .and_then(|rest| rest.split('\"').next())
            .and_then(|value| value.parse::<f32>().ok())
            .expect("svg width");
        assert!(
            width <= style.max_width + 0.1,
            "diagram width {width} must fit panel width {} in dark={dark}",
            style.max_width
        );
    }
}

#[test]
fn diagram_click_opens_full_viewer_and_context_menu_adds_sidebar_tab() {
    let mut state = State::demo_scene("empty");
    state.timeline = hermes_protocol::Timeline::new();
    state.timeline.apply_event(&hermes_protocol::GatewayEvent::new(
        "message.complete",
        None,
        json!({"text": "```mermaid\nflowchart TD\nSTART[\"Start\"] --> CHOICE{\"Choice?\"}\nCHOICE -- \"tak\" --> DONE[\"Done\"]\n```"}),
    ));
    let mut rt = runtime_with_size(state, true, (1240.0, 1400.0));
    let diagram_key = rt
        .elements()
        .iter()
        .filter_map(|element| element.key.clone())
        .find(|key| key.ends_with("-mermaid-diagram"))
        .expect("rendered mermaid diagram card");
    assert!(
        rt.find_by_role("button", "Open Mermaid diagram full size")
            .is_ok()
    );

    // Left click opens the full-window diagram viewer.
    click(&mut rt, &diagram_key);
    assert!(rt.state.diagram_viewer.is_some());
    assert!(rt.find("diagram-viewer").is_some());
    assert!(rt.find("diagram-viewer-diagram").is_some());
    assert!(rt.find("diagram-viewer-close").is_some());
    click(&mut rt, "diagram-viewer-close");
    assert!(rt.state.diagram_viewer.is_none());
    assert!(rt.find("diagram-viewer").is_none());

    // Right click opens the diagram context menu with sidebar/full-view actions.
    let (x, y) = rt.find(&diagram_key).expect("diagram card");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("diagram-context-menu").is_some());
    assert!(rt.find("diagram-menu-show-sidebar").is_some());
    assert!(rt.find("diagram-menu-open").is_some());
    assert!(rt.find("image-menu-download").is_none());
    click(&mut rt, "diagram-menu-show-sidebar");
    assert!(rt.state.right_sidebar_open());
    assert_eq!(rt.state.right_sidebar_tabs().len(), 2);
    assert!(matches!(
        &rt.state.right_sidebar_tabs()[1],
        crate::state::RightSidebarTab::Diagram { .. }
    ));
    assert!(rt.find("diagram-context-menu").is_none());
    assert!(rt.find("right-sidebar-diagram-1").is_some());
    assert!(rt.find("right-sidebar-diagram-1-card").is_some());

    // The sidebar diagram itself opens the same full-size viewer and the tab closes cleanly.
    click(&mut rt, "right-sidebar-diagram-1-card");
    assert!(rt.state.diagram_viewer.is_some());
    assert!(rt.find("diagram-viewer").is_some());
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.diagram_viewer.is_none());
    click(&mut rt, "right-sidebar-tab-close-1");
    assert_eq!(rt.state.right_sidebar_tabs().len(), 1);
}

#[test]
fn chat_width_setting_controls_transcript_panel_width_and_persists_choice() {
    let width_for = |width: crate::preferences::ChatWidth| {
        let mut state = State::demo_scene("empty");
        state.chat_width = width;
        let rt = runtime_with_size(state, true, (1800.0, 900.0));
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("transcript-column"))
            .expect("transcript-column")
            .rect[2]
    };
    let standard = width_for(crate::preferences::ChatWidth::Standard);
    let wide = width_for(crate::preferences::ChatWidth::Wide);
    let full = width_for(crate::preferences::ChatWidth::Full);
    assert!(
        standard > 0.0 && wide > standard + 100.0,
        "standard={standard} wide={wide}"
    );
    assert!(full > wide + 50.0, "wide={wide} full={full}");

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::Preferences;
    let mut rt = runtime_with_size(state, true, (1240.0, 900.0));
    for key in [
        "settings-chat-width-standard",
        "settings-chat-width-wide",
        "settings-chat-width-full",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "settings-chat-width-wide");
    assert_eq!(rt.state.chat_width, crate::preferences::ChatWidth::Wide);
    assert_eq!(
        rt.state.build_preferences_for_tests().chat_width,
        crate::preferences::ChatWidth::Wide
    );
    click(&mut rt, "settings-chat-width-full");
    assert_eq!(rt.state.chat_width, crate::preferences::ChatWidth::Full);
    click(&mut rt, "settings-chat-width-standard");
    assert_eq!(rt.state.chat_width, crate::preferences::ChatWidth::Standard);
    assert_eq!(
        rt.state.build_preferences_for_tests().chat_width,
        crate::preferences::ChatWidth::Standard
    );
}

#[test]
fn session_density_setting_switches_rows_to_one_line_with_time_on_the_right() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.settings_section = crate::state::SettingsSection::Preferences;
    let mut rt = runtime_with_size(state, true, (1240.0, 900.0));
    for key in [
        "settings-session-density-standard",
        "settings-session-density-compact",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "settings-session-density-compact");
    assert!(rt.state.compact_session_list);
    assert!(rt.state.build_preferences_for_tests().compact_session_list);
    click(&mut rt, "settings-session-density-standard");
    assert!(!rt.state.compact_session_list);
    assert!(!rt.state.build_preferences_for_tests().compact_session_list);

    let card_height = |compact: bool| {
        let mut state = State::demo_scene("demo");
        state.compact_session_list = compact;
        let rt = runtime(state, true);
        let card = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("session-card-0"))
            .expect("first session card");
        (rt, card.rect[3])
    };
    let (standard, standard_height) = card_height(false);
    assert!(standard.find("session-meta-0").is_some());
    assert!(standard.find("session-time-0").is_none());
    let standard_title_size = standard
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("session-title-0"))
        .expect("standard session title")
        .text_style
        .expect("standard title style")
        .size;
    let (mut compact, compact_height) = card_height(true);
    assert!(
        compact_height < standard_height - 10.0,
        "compact rows should be shorter: standard={standard_height} compact={compact_height}"
    );
    assert!(compact.find("session-meta-0").is_none());
    assert!(
        compact.find("session-menu-button-0").is_none(),
        "compact rows should not show the three-dot menu button"
    );
    let time = compact
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("session-time-0"))
        .expect("compact session time");
    assert!(
        time.text_style.expect("compact time style").size < standard_title_size,
        "compact time should use a smaller font"
    );
    let title = compact
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("session-title-0"))
        .expect("compact session title");
    assert!(
        title.text_style.expect("compact title style").size < standard_title_size,
        "compact title should use a slightly smaller font"
    );
    assert!(
        !time.text.clone().unwrap_or_default().is_empty(),
        "compact row should show the relative time"
    );
    assert!(
        time.rect[0] >= title.rect[0] + title.rect[2] - 1.0,
        "time should sit to the right of the session name: title={:?} time={:?}",
        title.rect,
        time.rect
    );

    // Compact rows rely on the context menu for session actions.
    let (x, y) = compact.find("session-row-0").expect("compact session row");
    compact.secondary_down(x, y);
    compact.secondary_up(x, y);
    compact.frame(1.0 / 60.0);
    compact.frame(1.0 / 60.0);
    assert!(compact.find("session-menu-popup").is_some());
    for key in [
        "session-menu-pin",
        "session-menu-archive",
        "session-menu-delete",
    ] {
        assert!(
            compact.find(key).is_some(),
            "missing context action `{key}`"
        );
    }
}

#[test]
fn compaction_handoff_scaffolding_is_hidden_and_preserved_live_asks_render() {
    let summary = "[CONTEXT COMPACTION — REFERENCE ONLY] Earlier turns were compacted into the summary below.\n\n--- END OF CONTEXT SUMMARY — respond to the message below, not the summary above ---";
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.timeline.load_history(&[
        serde_json::from_value(json!({
            "role": "user",
            "content": summary,
            "row_id": 1
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "role": "user",
            "content": format!("{summary}\n\nREAL ASK"),
            "row_id": 2
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "role": "assistant",
            "content": format!("{summary}\n\nActual answer."),
            "row_id": 3
        }))
        .unwrap(),
    ]);
    let rt = runtime(state, true);
    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect();
    let joined = texts.join("\n");
    assert!(!joined.contains("CONTEXT COMPACTION"), "{joined}");
    assert!(!joined.contains("Earlier turns were compacted"), "{joined}");
    assert!(joined.contains("REAL ASK"), "{joined}");
    assert!(joined.contains("Actual answer."), "{joined}");
}

#[test]
fn session_pin_menu_moves_row_to_pinned_section_and_persists() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-audit".to_owned());
    state.session_menu_open = true;
    let mut rt = runtime(state, true);
    assert!(rt.find("session-menu-popup").is_some());
    assert!(rt.find("session-menu-pin").is_some());
    assert!(rt.find("pinned-sessions-header").is_none());

    click(&mut rt, "session-menu-pin");
    assert!(rt.state.is_session_pinned("demo-audit"));
    assert_eq!(rt.state.visible_sessions()[0].id, "demo-audit");
    assert!(rt.find("pinned-sessions-header").is_some());
    assert!(rt.find("sessions-recent-header").is_some());
    // Pinned rows already sit in the PINNED section; no extra "Pinned" label is repeated.
    assert!(rt.find("session-pinned-badge-0").is_none());
    let texts = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>();
    assert!(
        !texts
            .iter()
            .any(|text| text == "Pinned" || text.contains("Pinned ·")),
        "pinned session row repeats the Pinned label: {texts:?}"
    );
    assert_eq!(
        rt.state.build_preferences_for_tests().pinned_sessions["default"],
        ["demo-audit"]
    );

    click(&mut rt, "session-menu-button-0");
    assert!(rt.find("session-menu-pin").is_some());
    click(&mut rt, "session-menu-pin");
    assert!(!rt.state.is_session_pinned("demo-audit"));
    assert_eq!(rt.state.visible_sessions()[0].id, "demo-rust");
    assert!(rt.find("pinned-sessions-header").is_none());
    assert!(
        !rt.state
            .build_preferences_for_tests()
            .pinned_sessions
            .contains_key("default")
    );
}

#[test]
fn archive_view_renders_empty_loading_error_and_restores_session() {
    // Empty state in archive view keeps active search hidden.
    let mut empty_state = State::demo_scene("empty");
    empty_state.archived_sessions.clear();
    let mut rt = runtime(empty_state, true);
    click(&mut rt, "session-archive-toggle");
    assert!(rt.state.session_archive_view);
    assert!(rt.find("archived-empty").is_some());
    assert!(rt.find("archived-sessions-refresh").is_some());
    assert!(rt.find("session-search").is_none());
    assert!(rt.find("session-list").is_some());

    let mut loading = State::demo_scene("empty");
    loading.archived_sessions.clear();
    loading.archived_sessions_loading = true;
    loading.session_archive_view = true;
    let loading_rt = runtime(loading, true);
    assert!(loading_rt.find("archived-sessions-loading").is_some());

    let mut errored = State::demo_scene("empty");
    errored.archived_sessions.clear();
    errored.session_archive_view = true;
    errored.archived_sessions_error =
        Some("Could not list archived sessions: gateway offline".to_owned());
    let error_rt = runtime(errored, true);
    assert!(error_rt.find("archived-sessions-error").is_some());
    assert!(
        error_rt
            .find_by_role("alert", "Could not list archived sessions: gateway offline")
            .is_ok()
    );

    // Restore requires confirmation, can be cancelled, then returns the row to chats.
    let state = State::demo_scene("empty");
    let mut rt = runtime(state, true);
    click(&mut rt, "session-archive-toggle");
    assert!(rt.find("archived-session-row-0").is_some());
    click(&mut rt, "archived-session-restore-0");
    assert!(rt.find("archived-restore-panel").is_some());
    click(&mut rt, "archived-restore-cancel");
    assert!(rt.find("archived-restore-panel").is_none());
    assert!(
        rt.state
            .archived_sessions
            .iter()
            .any(|row| row.id == "demo-old")
    );
    click(&mut rt, "archived-session-restore-0");
    click(&mut rt, "archived-restore-confirm");
    assert!(
        rt.state
            .archived_sessions
            .iter()
            .all(|row| row.id != "demo-old")
    );
    assert!(rt.state.sessions.iter().any(|row| row.id == "demo-old"));
    assert!(rt.find("archived-empty").is_some());
    click(&mut rt, "session-archive-toggle");
    assert!(!rt.state.session_archive_view);
    assert_eq!(rt.state.visible_sessions()[0].id, "demo-old");
}

#[test]
fn branch_from_message_button_confirms_when_busy_and_dispatches() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.busy = true;
    state.can_stop = true;
    state.timeline.load_history(&[
        serde_json::from_value(json!({
            "role": "user",
            "text": "first question",
            "row_id": 10
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "role": "assistant",
            "text": "first reply",
            "row_id": 11
        }))
        .unwrap(),
    ]);
    let mut rt = runtime(state, true);
    assert!(rt.find("branch-entry-0").is_some());
    assert!(rt.find("branch-entry-1").is_some());
    click(&mut rt, "branch-entry-0");
    for key in [
        "branch-confirm-card",
        "branch-scope-summary",
        "branch-scope-preview",
        "branch-title-input",
        "branch-title-hint",
        "branch-confirm-yes",
        "branch-confirm-no",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Copies 1 message through this user message"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Last copied message: \"first question\""),
        "{rendered}"
    );
    assert!(
        rendered.contains("gateway chooses the default title"),
        "{rendered}"
    );
    assert!(rt.state.pending_branch_message.is_some());
    click(&mut rt, "branch-confirm-no");
    assert!(rt.find("branch-confirm-card").is_none());
    assert!(rt.state.pending_branch_message.is_none());

    // A custom title is trimmed and reported with the message source on success.
    click(&mut rt, "branch-entry-1");
    assert!(rt.find("branch-confirm-card").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Copies 2 messages through this assistant reply"),
        "{rendered}"
    );
    rt.update(|s, tx| {
        s.branch_title_draft = rune::TextEdit::new("Release notes branch");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Custom title: 20/200"), "{rendered}");
    click(&mut rt, "branch-confirm-yes");
    assert!(rt.find("branch-confirm-card").is_none());
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("branch created locally from this message with title \"Release notes branch\" (source: assistant reply)")
    );

    // Empty title keeps the gateway default wording.
    click(&mut rt, "branch-entry-0");
    click(&mut rt, "branch-confirm-yes");
    assert!(
        !rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("with title")
    );
}
#[test]
fn server_request_option_card_selects_an_option_and_submits() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.pending_server_request = Some(PendingServerRequest::new(
        json!("theme-1"),
        "theme.pick".to_owned(),
        &json!({"session_id": "demo-runtime", "picker": "layout"}),
    ));
    let mut rt = runtime(state, true);
    for key in [
        "server-request-card",
        "server-request-options",
        "server-request-option-0",
        "server-request-option-1",
        "server-request-submit",
        "server-request-skip",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    click(&mut rt, "server-request-option-1");
    assert_eq!(
        rt.state.server_request_choice.as_deref(),
        Some("terminal-deck")
    );
    click(&mut rt, "server-request-skip");
    assert!(rt.state.pending_server_request.is_none());
    assert!(rt.state.server_request_choice.is_none());
}

#[test]
fn pinned_session_menu_moves_pin_up_and_down() {
    let mut state = State::demo_scene("empty");
    state.set_session_pinned("demo-rust", true);
    state.set_session_pinned("demo-audit", true);
    state.selected = Some("demo-audit".to_owned());
    state.session_menu_open = true;
    let mut rt = runtime(state, true);
    assert_eq!(
        rt.state
            .visible_sessions()
            .iter()
            .take(2)
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["demo-rust", "demo-audit"]
    );
    assert!(rt.find("session-menu-pin-up").is_some());
    assert!(rt.find("session-menu-pin-down").is_some());
    click(&mut rt, "session-menu-pin-up");
    assert_eq!(
        rt.state
            .visible_sessions()
            .iter()
            .take(2)
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["demo-audit", "demo-rust"]
    );
    click(&mut rt, "session-menu-button-0");
    click(&mut rt, "session-menu-pin-down");
    assert_eq!(
        rt.state
            .visible_sessions()
            .iter()
            .take(2)
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["demo-rust", "demo-audit"]
    );
}

#[test]
fn signin_oauth_waiting_state_exposes_copy_link_action() {
    let mut state = State::demo_scene("signin-oauth");
    let form = state.sign_in.as_mut().expect("oauth form");
    form.oauth_url = Some("https://idp.example/oauth/authorize?state=copy-me".to_owned());
    let mut rt = runtime(state, true);
    assert!(rt.find("signin-oauth-url").is_some());
    assert!(rt.find("signin-oauth-copy").is_some());
    click(&mut rt, "signin-oauth-copy");
    assert_eq!(
        rt.take_copy_request().as_deref(),
        Some("https://idp.example/oauth/authorize?state=copy-me")
    );
}

#[test]
fn groups_capabilities_panel_shows_checking_unavailable_and_retry_without_actions() {
    use crate::state::{GroupCapabilitiesFailure, GroupCapabilitiesStatus};

    let action_keys = [
        "groups-action-create",
        "groups-action-rename",
        "groups-action-disband",
        "groups-action-retry",
        "groups-action-discard",
        "groups-action-approve",
        "groups-action-stop",
        "groups-action-upload",
        "groups-action-download",
    ];

    // Checking state: no action is offered before capabilities confirm support.
    let mut rt = runtime(State::demo_scene("groups-checking"), true);
    assert!(rt.find("groups-panel").is_some());
    assert!(rt.find("groups-capabilities-checking").is_some());
    assert!(rt.find("groups-capabilities-ready").is_none());
    assert!(rt.find("groups-actions-card").is_none());
    for key in action_keys {
        assert!(
            rt.find(key).is_none(),
            "unexpected `{key}` before capabilities"
        );
    }
    // The panel opens from the sidebar and closes back to the app.
    click(&mut rt, "groups-back-to-app");
    assert!(rt.find("groups-panel").is_none());
    click(&mut rt, "open-groups-panel");
    assert!(rt.find("groups-panel").is_some());

    // Too-old / unavailable state shows a readable static message and Retry, never raw text
    // or unconfirmed actions. Retry returns to the checking state.
    let mut rt = runtime(State::demo_scene("groups-unavailable"), true);
    assert!(rt.find("groups-capabilities-unavailable").is_some());
    assert!(rt.find("groups-capabilities-error").is_some());
    assert!(rt.find("groups-capabilities-retry").is_some());
    for key in action_keys {
        assert!(
            rt.find(key).is_none(),
            "unexpected `{key}` while unavailable"
        );
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("too old for gateway-owned group chats"),
        "{rendered}"
    );
    assert!(rendered.contains("Update Hermes"), "{rendered}");
    assert!(
        rendered.contains("Gateway group chat support"),
        "{rendered}"
    );
    click(&mut rt, "groups-capabilities-retry");
    assert!(rt.find("groups-capabilities-checking").is_some());
    assert!(rt.find("groups-capabilities-unavailable").is_none());
    assert!(rt.find("groups-capabilities-retry").is_none());
    for key in action_keys {
        assert!(rt.find(key).is_none(), "unexpected `{key}` after retry");
    }

    // Every unavailable reason renders its distinct safe message + Retry and no actions.
    for (failure, expected) in [
        (
            GroupCapabilitiesFailure::NoConnection,
            "Not connected to a gateway",
        ),
        (
            GroupCapabilitiesFailure::TooOld,
            "too old for gateway-owned group chats",
        ),
        (
            GroupCapabilitiesFailure::DriverUnavailable,
            "group chat driver is not running or is outdated",
        ),
        (
            GroupCapabilitiesFailure::Unreachable,
            "Could not reach the gateway",
        ),
        (
            GroupCapabilitiesFailure::Unreadable,
            "capabilities this client could not read",
        ),
    ] {
        let mut state = State::demo_scene("groups-unavailable");
        state
            .seed_group_capabilities_status_for_test(GroupCapabilitiesStatus::Unavailable(failure));
        let rt = runtime(state, true);
        let rendered = rt
            .elements()
            .iter()
            .filter_map(|element| element.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains(expected), "{failure:?}: {rendered}");
        assert!(rt.find("groups-capabilities-retry").is_some());
        assert!(rt.find("groups-capabilities-error").is_some());
        for key in action_keys {
            assert!(rt.find(key).is_none(), "{failure:?} offered `{key}`");
        }
    }
}

#[test]
fn groups_capabilities_ready_panel_gates_methods_and_shows_seatable_profiles() {
    use crate::state::GroupCapabilitiesStatus;

    let rt = runtime(State::demo_scene("groups-capabilities"), true);
    assert!(rt.find("groups-capabilities-ready").is_some());
    assert!(rt.find("groups-actions-card").is_some());
    assert!(rt.find("groups-actions-none").is_none());
    for key in [
        "groups-action-create",
        "groups-action-rename",
        "groups-action-disband",
        "groups-action-retry",
        "groups-action-discard",
        "groups-action-approve",
        "groups-action-stop",
        "groups-action-upload",
        "groups-action-download",
    ] {
        assert!(rt.find(key).is_some(), "missing confirmed action `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Seatable profiles: default, research"),
        "{rendered}"
    );
    assert!(
        rendered.contains("default · demo · socket generation 1"),
        "{rendered}"
    );
    assert!(rt.find("groups-capabilities-retry").is_none());
    assert!(rt.find("groups-capabilities-checking").is_none());

    // The panel renders in the light theme as well.
    let light = runtime(State::demo_scene("groups-capabilities"), false);
    assert!(light.find("groups-panel").is_some());
    assert!(light.find("groups-action-create").is_some());

    // A gateway that lists only some methods gets only those confirmed actions in the UI.
    let limited = hermes_protocol::assess_group_capabilities(&json!({
        "driver": true,
        "persistent_process": true,
        "features": [],
        "methods": ["groups.list"],
        "seatable_profiles": []
    }));
    let mut state = State::demo_scene("groups-capabilities");
    state.seed_group_capabilities_status_for_test(GroupCapabilitiesStatus::Ready(limited));
    let rt = runtime(state, true);
    assert!(rt.find("groups-actions-none").is_some());
    assert!(rt.find("groups-action-create").is_none());
    assert!(rt.find("groups-action-stop").is_none());
    assert!(rt.find("groups-action-discard").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Seatable profiles: none are currently seatable"),
        "{rendered}"
    );

    // Missing seatable_profiles stays backward compatible (no filter).
    let no_seatable = hermes_protocol::assess_group_capabilities(&json!({
        "driver": true,
        "persistent_process": false,
        "features": []
    }));
    let mut state = State::demo_scene("groups-capabilities");
    state.seed_group_capabilities_status_for_test(GroupCapabilitiesStatus::Ready(no_seatable));
    let rt = runtime(state, true);
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Seatable profiles: all profiles on this connection"),
        "{rendered}"
    );
    // Successful answer without a methods list offers every action.
    assert!(rt.find("groups-action-create").is_some());
    assert!(rt.find("groups-action-discard").is_some());

    // The regular demo scene opens the panel from the sidebar with the demo fixture ready.
    let mut rt = runtime(State::demo_scene("empty"), true);
    click(&mut rt, "open-groups-panel");
    assert!(rt.find("groups-panel").is_some());
    assert!(rt.find("groups-capabilities-ready").is_some());
}

#[test]
fn group_room_list_sidebar_renders_rooms_empty_error_loading_and_selection() {
    use crate::state::{GroupCapabilitiesFailure, GroupCapabilitiesStatus, GroupRoomListState};

    // Populated list with member counts, New group chat entry point and clickable room rows.
    let mut rt = runtime(State::demo_scene("groups-sidebar"), true);
    for key in [
        "sidebar-groups",
        "sidebar-groups-header",
        "sidebar-groups-refresh",
        "sidebar-groups-new",
        "group-room-0",
        "group-room-1",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("GROUP CHATS"), "{rendered}");
    assert!(rendered.contains("New group chat"), "{rendered}");
    assert!(rendered.contains("Release room"), "{rendered}");
    assert!(rendered.contains("3 members"), "{rendered}");
    assert!(rendered.contains("Research sync"), "{rendered}");
    assert!(rendered.contains("2 members"), "{rendered}");
    assert!(rt.find("sidebar-groups-empty").is_none());
    assert!(rt.find("sidebar-groups-error").is_none());

    // New group chat opens the creation dialog; Cancel closes it without changing the list.
    click(&mut rt, "sidebar-groups-new");
    assert!(rt.find("group-create-dialog").is_some());
    assert_eq!(rt.state.group_create_name.text, "");
    click(&mut rt, "group-create-cancel");
    assert!(rt.find("group-create-dialog").is_none());
    assert!(rt.state.group_create_error.is_none());

    // Clicking a room binds its exact identity and opens the room workspace; Back returns to
    // the capability panel and clears the selection.
    click(&mut rt, "group-room-0");
    assert!(rt.find("groups-panel").is_some());
    assert!(rt.find("group-room-workspace").is_some());
    assert!(rt.find("group-room-title").is_some());
    assert!(rt.find("group-room-binding").is_some());
    assert!(rt.find("group-room-members").is_some());
    let selection = rt.state.selected_group_room.clone().expect("selected room");
    assert_eq!(selection.connection_id, "demo");
    assert_eq!(selection.profile, "default");
    assert_eq!(selection.room_id, "demo-release");
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Release room"), "{rendered}");
    assert!(
        rendered.contains("default · demo · demo-release"),
        "{rendered}"
    );
    assert!(rendered.contains("Round 2 of 3"), "{rendered}");
    click(&mut rt, "group-room-back");
    assert!(rt.find("groups-panel").is_some());
    assert!(rt.find("groups-capabilities-ready").is_some());
    assert!(rt.state.selected_group_room.is_none());
    click(&mut rt, "groups-back-to-app");
    assert!(rt.find("groups-panel").is_none());
    assert!(rt.find("group-room-0").is_some());

    // Empty state is explicit (no rows, no error).
    let empty = runtime(State::demo_scene("groups-sidebar-empty"), true);
    assert!(empty.find("sidebar-groups-empty").is_some());
    assert!(empty.find("sidebar-groups-new").is_some());
    assert!(empty.find("group-room-0").is_none());
    assert!(empty.find("sidebar-groups-error").is_none());
    assert!(empty.find("sidebar-groups-loading").is_none());

    // Initial/loading state shows the loading row, not the empty state.
    let mut loading = State::demo_scene("groups-sidebar-empty");
    loading.seed_group_rooms_state_for_test(GroupRoomListState {
        rooms: Vec::new(),
        loading: true,
        loaded: false,
        error: None,
    });
    let loading = runtime(loading, true);
    assert!(loading.find("sidebar-groups-loading").is_some());
    assert!(loading.find("sidebar-groups-empty").is_none());
    assert!(loading.find("sidebar-groups-error").is_none());

    // Error keeps the last good list, shows a safe message + Retry; Retry clears the error.
    let mut rt = runtime(State::demo_scene("groups-sidebar-error"), true);
    assert!(rt.find("sidebar-groups-error").is_some());
    assert!(rt.find("sidebar-groups-retry").is_some());
    assert!(rt.find("group-room-0").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Could not load group chats from the gateway."),
        "{rendered}"
    );
    click(&mut rt, "sidebar-groups-retry");
    assert!(rt.find("sidebar-groups-error").is_none());
    assert!(rt.find("group-room-0").is_some());
    assert!(rt.find("sidebar-groups-refresh").is_some());

    // Light theme renders the same group section.
    let light = runtime(State::demo_scene("groups-sidebar"), false);
    assert!(light.find("sidebar-groups").is_some());
    assert!(light.find("group-room-0").is_some());

    // Capability checking/unavailable states in the sidebar suppress room actions and offer Retry.
    let mut checking = State::demo_scene("groups-sidebar");
    checking.groups_open = false;
    checking.seed_group_capabilities_status_for_test(GroupCapabilitiesStatus::Checking);
    let checking = runtime(checking, true);
    assert!(checking.find("sidebar-groups-checking").is_some());
    assert!(checking.find("sidebar-groups-new").is_none());
    assert!(checking.find("group-room-0").is_none());

    let mut unavailable = State::demo_scene("groups-sidebar");
    unavailable.groups_open = false;
    unavailable.seed_group_capabilities_status_for_test(GroupCapabilitiesStatus::Unavailable(
        GroupCapabilitiesFailure::DriverUnavailable,
    ));
    let mut rt = runtime(unavailable, true);
    assert!(rt.find("sidebar-groups-error").is_some());
    assert!(rt.find("sidebar-groups-retry").is_some());
    assert!(rt.find("sidebar-groups-new").is_none());
    assert!(rt.find("group-room-0").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("group chat driver is not running or is outdated"),
        "{rendered}"
    );
    click(&mut rt, "sidebar-groups-retry");
    // Demo Retry on an unavailable capability moves through checking without offering actions.
    assert!(rt.find("sidebar-groups-checking").is_some());
    assert!(rt.find("sidebar-groups-new").is_none());
    assert!(rt.find("group-room-0").is_none());
}

#[test]
fn group_create_dialog_validates_filters_busy_states_and_creates_in_demo() {
    use crate::state::{GroupCapabilitiesFailure, GroupCapabilitiesStatus};

    // Demo creation scene: prefilled valid draft, peer note, selection counter and Create.
    let mut rt = runtime(State::demo_scene("groups-create"), true);
    for key in [
        "group-create-dialog",
        "group-create-title",
        "group-create-route",
        "group-create-peer-note",
        "group-create-name",
        "group-create-search",
        "group-create-count",
        "group-create-bot-default",
        "group-create-bot-research",
        "group-create-bot-list",
        "group-create-selection-count",
        "group-create-submit",
        "group-create-cancel",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(rt.find("group-create-validation").is_none());
    assert!(rt.find("group-create-plan-error").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Bots on other computers are not supported yet"),
        "{rendered}"
    );
    assert!(
        rendered.contains("2 / 6 selected · choose 2–6 bots"),
        "{rendered}"
    );
    click(&mut rt, "group-create-submit");
    assert!(rt.find("group-create-dialog").is_none());
    assert!(rt.find("groups-panel").is_some());
    assert!(rt.find("group-room-workspace").is_some());
    let binding = rt
        .state
        .selected_group_room
        .clone()
        .expect("created room selected");
    assert_eq!(binding.connection_id, "demo");
    assert_eq!(binding.profile, "default");
    assert!(binding.room_id.starts_with("group-room-"));
    assert_eq!(rt.state.group_room_owners.len(), 1);
    assert_eq!(rt.state.group_room_owners[0].name, "Release planning");
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Release planning"), "{rendered}");
    assert!(
        rendered.contains(&format!("default · demo · {}", binding.room_id)),
        "{rendered}"
    );
    click(&mut rt, "group-room-back");
    assert!(rt.state.selected_group_room.is_none());
    click(&mut rt, "groups-back-to-app");
    assert!(rt.find("groups-panel").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Release planning"), "{rendered}");
    assert!(rt.state.group_room_owners[0].name == "Release planning");

    // Empty dialog shows the local name error; search filters the picker; picking two bots
    // clears the validation error and closes via Cancel without creating anything.
    let mut state = State::demo_scene("groups-sidebar");
    state.request_new_group_chat();
    let mut rt = runtime(state, true);
    assert!(rt.find("group-create-validation").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Enter a group name."), "{rendered}");
    rt.update(|s, tx| {
        s.group_create_name = rune::TextEdit::new("My room");
        s.group_create_search = rune::TextEdit::new("research");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-create-bot-research").is_some());
    assert!(rt.find("group-create-bot-default").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Select at least 2 bots for a group chat."),
        "{rendered}"
    );
    click(&mut rt, "group-create-bot-research");
    assert_eq!(rt.state.group_create_selected, ["research"]);
    rt.update(|s, tx| {
        s.group_create_search = rune::TextEdit::new("");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("group-create-bot-default").is_some());
    click(&mut rt, "group-create-bot-default");
    assert_eq!(rt.state.group_create_selected, ["research", "default"]);
    assert!(rt.find("group-create-validation").is_none());
    click(&mut rt, "group-create-cancel");
    assert!(rt.find("group-create-dialog").is_none());
    assert!(rt.state.group_room_owners.is_empty());

    // Off-connection selection is rejected locally with the peer-support message and a
    // disabled Create button.
    let mut off = State::demo_scene("groups-sidebar");
    off.request_new_group_chat();
    off.group_create_name = rune::TextEdit::new("Mixed room");
    off.group_create_selected = vec!["default".to_owned(), "other-computer".to_owned()];
    let rt = runtime(off, true);
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Bots on other computers are not supported yet"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Switch to the connection where those bots run"),
        "{rendered}"
    );
    assert!(!rt.state.can_submit_group_create());

    // Busy form is locked: shows progress, ignores repeated submit, and Cancel cannot close it.
    let mut busy = State::demo_scene("groups-create");
    busy.group_create_busy = true;
    busy.group_create_busy_text = "Creating group chat…".to_owned();
    let mut rt = runtime(busy, true);
    assert!(rt.find("group-create-busy").is_some());
    click(&mut rt, "group-create-cancel");
    assert!(rt.state.group_create_dialog_open);
    rt.update(|s, tx| {
        s.submit_group_create();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.group_create_busy);

    // Unavailable plan keeps draft, disables Create, shows reason + Retry.
    let mut unavailable = State::demo_scene("groups-sidebar");
    unavailable.groups_open = false;
    unavailable.seed_group_capabilities_status_for_test(GroupCapabilitiesStatus::Unavailable(
        GroupCapabilitiesFailure::TooOld,
    ));
    unavailable.request_new_group_chat();
    unavailable.group_create_name = rune::TextEdit::new("Keep my draft");
    unavailable.group_create_selected = vec!["default".to_owned(), "research".to_owned()];
    let rt = runtime(unavailable, true);
    assert!(rt.find("group-create-plan-error").is_some());
    assert!(rt.find("group-create-retry").is_some());
    assert!(!rt.state.can_submit_group_create());
    assert_eq!(rt.state.group_create_name.text, "Keep my draft");
    assert_eq!(rt.state.group_create_selected, ["default", "research"]);

    // Error + notice states render explicitly (e.g. refusal detail and uncertain retry notice).
    let mut failed = State::demo_scene("groups-create");
    failed.group_create_error =
        Some("Could not create group chat: member 1 profile 'beta' is parked".to_owned());
    failed.group_create_notice = Some("Could not confirm whether the group chat was created. Retry sends the same request safely.".to_owned());
    let rt = runtime(failed, true);
    assert!(rt.find("group-create-error").is_some());
    assert!(rt.find("group-create-notice").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("member 1 profile 'beta' is parked"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Retry sends the same request safely"),
        "{rendered}"
    );

    // Light theme renders the dialog too.
    let light = runtime(State::demo_scene("groups-create"), false);
    assert!(light.find("group-create-dialog").is_some());
    assert!(light.find("group-create-submit").is_some());
}

#[test]
fn operations_card_content_is_inset_from_card_edges() {
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    }

    use hermes_protocol::OperationalModule;
    for module in [
        OperationalModule::Cron,
        OperationalModule::UsageBilling,
        OperationalModule::Logs,
    ] {
        let mut state = State::demo_scene("empty");
        state.settings_open = true;
        state.settings_section = crate::state::SettingsSection::Operations;
        state.select_operations_module(module);
        let rt = runtime(state, true);
        let card = rect(&rt, "settings-card-operations");
        for key in ["operations-refresh", "operations-module-webhooks"] {
            let child = rect(&rt, key);
            assert!(
                child[0] >= card[0] + 12.0 - 1.0 && child[1] >= card[1] + 12.0 - 1.0,
                "{key} should be inset from the Operations card edges: child={child:?} card={card:?}"
            );
        }
    }
}

#[test]
fn usage_billing_summary_cards_fill_row_with_equal_heights() {
    use hermes_protocol::OperationalModule;

    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    }

    for width in [1240.0_f32, 1024.0] {
        let mut state = State::demo_scene("empty");
        state.settings_open = true;
        state.set_settings_section(crate::state::SettingsSection::Operations);
        state.select_operations_module(OperationalModule::UsageBilling);
        let rt = runtime_with_size(state, true, (width, 2400.0));
        let row = rect(&rt, "usage-billing-cards");
        let cards: Vec<[f32; 4]> = [
            "usage-billing-card-tokens",
            "usage-billing-card-cost",
            "usage-billing-card-plan",
        ]
        .iter()
        .map(|key| rect(&rt, key))
        .collect();
        for (index, card) in cards.iter().enumerate() {
            assert!(
                card[0] >= row[0] - 1.0 && card[0] + card[2] <= row[0] + row[2] + 1.0,
                "{width}: card {index} leaves the summary row horizontally: card={card:?} row={row:?}"
            );
        }
        // Cards on the same line share one height; the first line is equal-height.
        let first_line: Vec<&[f32; 4]> = cards
            .iter()
            .filter(|card| (card[1] - cards[0][1]).abs() < 1.0)
            .collect();
        for card in &first_line {
            assert!(
                (card[3] - first_line[0][3]).abs() < 1.0,
                "{width}: cards on one line must have equal heights: {first_line:?}"
            );
        }
        if width >= 1100.0 {
            assert_eq!(
                first_line.len(),
                3,
                "wide layout should keep all cards on one line"
            );
            // Three capped cards fill a row narrower than 3 * cap; wider rows keep the cap instead
            // of stretching each card past it.
            let cap = 340.0_f32;
            let gaps = 2.0 * 8.0;
            if row[2] <= 3.0 * cap + gaps {
                let right = cards.iter().map(|c| c[0] + c[2]).fold(f32::MIN, f32::max);
                assert!(
                    (row[0] + row[2] - right).abs() < 2.0,
                    "{width}: narrow wide layout should fill the row: right={right} row_right={}",
                    row[0] + row[2]
                );
            }
        }
    }
}

#[test]
fn billing_summary_cards_stay_capped_and_no_card_fills_a_wrapped_row() {
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    }

    const CAP: f32 = 340.0;
    const KEYS: [&str; 3] = [
        "usage-billing-card-tokens",
        "usage-billing-card-cost",
        "usage-billing-card-plan",
    ];
    for width in [1920.0_f32, 1024.0, 900.0] {
        let mut state = State::demo_scene("empty");
        state.settings_open = true;
        state.set_settings_section(crate::state::SettingsSection::Billing);
        state.refresh_billing_page();
        let rt = runtime_with_size(state, true, (width, 2400.0));
        let row = rect(&rt, "usage-billing-cards");
        let cards: Vec<[f32; 4]> = KEYS.iter().map(|key| rect(&rt, key)).collect();
        for (index, card) in cards.iter().enumerate() {
            assert!(
                card[2] <= CAP + 1.0,
                "{width}: card {index} exceeds the {CAP} px cap: {card:?}"
            );
        }
        // A card alone on its line must not stretch to the full row (the 1024 px case).
        let line_of_last: Vec<&[f32; 4]> = cards
            .iter()
            .filter(|card| (card[1] - cards[2][1]).abs() < 1.0)
            .collect();
        if line_of_last.len() == 1 {
            assert!(
                cards[2][2] < row[2] - 1.0,
                "{width}: a lone wrapped card fills the row: card={:?} row={row:?}",
                cards[2]
            );
        }
        // Cards that share a line have equal heights, wherever they wrap.
        let lines: Vec<&[f32; 4]> = cards
            .iter()
            .filter(|card| (card[1] - cards[0][1]).abs() < 1.0)
            .collect();
        for card in &lines {
            assert!(
                (card[3] - lines[0][3]).abs() < 1.0,
                "{width}: first-line cards differ in height: {lines:?}"
            );
        }
    }
}

#[test]
fn settings_card_text_keeps_an_inset_from_card_edges() {
    use crate::state::SettingsSection;

    const SECTIONS: [SettingsSection; 11] = [
        SettingsSection::Preferences,
        SettingsSection::Connection,
        SettingsSection::Models,
        SettingsSection::Updates,
        SettingsSection::Privacy,
        SettingsSection::KeybindingsNotifications,
        SettingsSection::LanguageBackup,
        SettingsSection::PluginsBilling,
        SettingsSection::Operations,
        SettingsSection::Billing,
        SettingsSection::System,
    ];
    const INSET: f32 = 8.0;
    let mut violations = Vec::new();
    for size in [(1240.0_f32, 800.0_f32), (1024.0, 720.0)] {
        for section in SECTIONS {
            let mut state = State::demo_scene("empty");
            state.settings_open = true;
            state.set_settings_section(section);
            let rt = runtime_with_size(state, true, size);
            let elements = rt.elements();
            let cards: Vec<_> = elements
                .iter()
                .filter(|element| {
                    element
                        .key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("settings-card-"))
                })
                .collect();
            for card in cards {
                let [cx, cy, cw, ch] = card.rect;
                let prefix = format!("{}/", card.path);
                for element in elements.iter().filter(|element| {
                    element.path.starts_with(&prefix)
                        && element.text.as_deref().is_some_and(|text| !text.is_empty())
                }) {
                    let [x, y, w, h] = element.rect;
                    let text = element.text.clone().unwrap_or_default();
                    if x < cx + INSET || x + w > cx + cw - INSET || y < cy + 4.0 || y + h > cy + ch
                    {
                        violations.push(format!(
                            "{size:?} {section:?} {:?} text {text:?} rect={:?} card={:?}",
                            card.key, element.rect, card.rect
                        ));
                    }
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "{} settings text(s) touch card edges:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn right_sidebar_scenes_keep_chat_and_composer_clear_of_the_sidebar() {
    fn info(rt: &Runtime<State>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
    }
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        info(rt, key)
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    }

    for scene in ["files", "file-preview"] {
        for (dark, size) in [
            (true, (1240.0_f32, 800.0_f32)),
            (true, (1024.0, 720.0)),
            (false, (1240.0, 800.0)),
            (false, (1024.0, 720.0)),
        ] {
            // The demo scene sets its own appearance, so the light pass must set it explicitly.
            let mut state = State::demo_scene(scene);
            state.appearance = Some(dark);
            let rt = runtime_with_size(state, dark, size);
            let sidebar_left = rect(&rt, "right-sidebar-shell")[0];
            let shell = rect(&rt, "composer-shell");
            let shell_right = shell[0] + shell[2];
            let context = format!(
                "{scene} {} at {size:?}",
                if dark { "dark" } else { "light" }
            );
            assert_chat_header_clear_of_right_sidebar(&rt, sidebar_left, &context);

            let transcript = rect(&rt, "transcript-column");
            assert!(
                transcript[0] + transcript[2] <= sidebar_left + 1.0,
                "{context}: transcript runs under the right sidebar: {transcript:?} sidebar_left={sidebar_left}"
            );
            assert!(
                shell_right <= sidebar_left + 1.0,
                "{context}: composer runs under the right sidebar: shell={shell:?}"
            );

            // Every control in the composer footer must stay inside the composer frame.
            for key in [
                "attach-file",
                "attach-screenshot",
                "model-pill",
                "options-pill",
                "send",
            ] {
                let Some(element) = info(&rt, key) else {
                    continue;
                };
                let [x, _, w, _] = element.rect;
                assert!(
                    x >= shell[0] - 1.0 && x + w <= shell_right + 1.0,
                    "{context}: `{key}` is outside the composer frame: rect={:?} shell={shell:?}",
                    element.rect
                );
            }

            // HER-240: at the default size the footer stays one row and keeps its status.
            let controls = rect(&rt, "composer-controls");
            if size == (1240.0, 800.0) {
                assert!(
                    controls[3] <= 32.0,
                    "{context}: composer footer wraps to {} px tall",
                    controls[3]
                );
            }
            assert!(
                rt.elements()
                    .iter()
                    .any(|element| element.text.as_deref() == Some("Demo mode")),
                "{context}: the footer status is missing"
            );

            // The keyboard hint is sized to the composer. When shown it must not be clipped at the
            // sidebar edge; when the composer is too narrow it is hidden.
            if let Some(hint) = rt
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("composer-shortcut-hints"))
            {
                assert!(
                    hint.rect[0] + hint.rect[2] <= shell_right + 1.0,
                    "{context}: keyboard hint is clipped by the composer frame: {:?}",
                    hint.rect
                );
            }
        }
    }
}

/// The chat title and subtitle stay left of the right sidebar's toggle and outside the sidebar
/// (HER-241). They are truncated, so the check is on their boxes, not on the glyphs.
fn assert_chat_header_clear_of_right_sidebar(
    rt: &Runtime<State>,
    sidebar_left: f32,
    context: &str,
) {
    let rect_of = |key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{context}: missing element `{key}`"))
            .rect
    };
    let toggle = rect_of("right-sidebar-toggle");
    for key in ["chat-title", "chat-subtitle"] {
        let r = rect_of(key);
        assert!(
            r[0] + r[2] <= toggle[0] + 1.0,
            "{context}: `{key}` runs into the right sidebar toggle: {r:?} toggle={toggle:?}"
        );
        assert!(
            r[0] + r[2] <= sidebar_left + 1.0,
            "{context}: `{key}` runs under the right sidebar: {r:?} sidebar_left={sidebar_left}"
        );
    }
}

#[test]
fn chat_header_title_stays_clear_of_right_sidebar_with_a_long_title() {
    for dark in [true, false] {
        for size in [(1240.0_f32, 800.0_f32), (1024.0, 720.0)] {
            let mut state = State::demo_scene("files");
            state.appearance = Some(dark);
            state.title =
                "A very long chat title that keeps going past any header width ".repeat(4);
            let rt = runtime_with_size(state, dark, size);
            let sidebar_left = rt
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("right-sidebar-shell"))
                .expect("right sidebar is open in the files scene")
                .rect[0];
            let context = format!("long title, dark={dark} at {size:?}");
            assert_chat_header_clear_of_right_sidebar(&rt, sidebar_left, &context);
        }
    }
}

#[test]
fn approval_text_renders_inline_code_and_keeps_markup_inert() {
    let mut state = State::demo_scene("empty");
    let request: ApprovalRequest = serde_json::from_value(json!({
        "session_id": "s",
        "request_id": "r-inline",
        "command": "rm -rf build",
        "description": "Clear `build` <img src=x onerror=alert(1)> [docs](https://evil.example)",
        "tool_name": "terminal",
        "choices": ["once", "deny"],
        "allow_session": false,
        "allow_permanent": false,
        "risk": "Deletes `build/` only.",
        "why": "Approval mode is `manual`; see @file:secret.txt and https://evil.example/x"
    }))
    .unwrap();
    state.pending_approval = Some(PendingApproval::new(ApprovalReply::Demo, request));
    let rt = runtime(state, true);

    let why = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("approval-why"))
        .expect("approval-why");
    let why_text = why.text.clone().unwrap_or_default();
    assert!(
        why_text.contains("Why: Approval mode is manual"),
        "{why_text:?}"
    );
    assert!(
        !why_text.contains('`'),
        "raw backticks left in `why`: {why_text:?}"
    );
    assert!(
        why_text.contains("@file:secret.txt") && why_text.contains("https://evil.example/x"),
        "mentions and URLs must stay plain text: {why_text:?}"
    );
    let card_text = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !card_text.contains("`build`"),
        "raw backticks in description: {card_text}"
    );
    assert!(
        !card_text.contains("`build/`"),
        "raw backticks in risk: {card_text}"
    );
    // Markup is shown literally, exactly as the gateway sent it.
    assert!(
        card_text.contains("Clear build <img src=x onerror=alert(1)> [docs](https://evil.example)"),
        "markup must stay literal text: {card_text}"
    );
    // Links and mentions must not become active targets.
    assert!(
        rt.elements()
            .into_iter()
            .all(|element| element.role != "link"),
        "approval text must not expose links"
    );
}

#[test]
fn profile_picker_rows_fit_inside_the_list_without_clipping() {
    let rt = runtime_with_size(State::demo_scene("profiles"), true, (1240.0, 800.0));
    let first = |key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    };
    let list = first("profile-list-scroll");
    let list_bottom = list[1] + list[3];
    let count = rt.state.profiles.len().min(3);
    assert!(
        count >= 3,
        "the profiles scene should list at least three profiles"
    );
    for index in 0..count {
        let row = first(&format!("profile-option-{index}"));
        assert!(
            row[1] >= list[1] - 1.0 && row[1] + row[3] <= list_bottom + 1.0,
            "profile row {index} is clipped by the picker list: row={row:?} list={list:?}"
        );
    }
}

/// The profile list follows its rows, whether or not each row has a model line, and only scrolls
/// once the rows pass the cap (HER-245).
#[test]
fn profile_list_height_follows_measured_rows() {
    fn list_and_rows(rt: &Runtime<State>) -> (f32, Vec<f32>) {
        let find = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element `{key}`"))
                .rect
        };
        let list = find("profile-list-scroll");
        let heights = (0..rt.state.profiles.len())
            .map(|index| find(&format!("profile-option-{index}"))[3])
            .collect();
        (list[3], heights)
    }

    // Mixed rows: every other profile has no provider/model line.
    let mut mixed = State::demo_scene("profiles");
    for (index, profile) in mixed.profiles.iter_mut().enumerate() {
        if index % 2 == 0 {
            profile.model = None;
            profile.provider = None;
        }
    }
    let rt = runtime_with_size(mixed, true, (1240.0, 800.0));
    let (list_h, heights) = list_and_rows(&rt);
    let distinct: std::collections::BTreeSet<i32> =
        heights.iter().map(|h| h.round() as i32).collect();
    assert!(
        distinct.len() > 1,
        "the scene should mix row heights: {heights:?}"
    );
    let rows_total: f32 = heights.iter().sum::<f32>() + 3.0 * (heights.len() - 1) as f32;
    assert!(
        rows_total <= 360.0 && (list_h - rows_total).abs() <= 1.0,
        "list should hug its rows: list={list_h} rows_total={rows_total} heights={heights:?}"
    );

    // Many profiles: the list stops at the cap and the rows overflow into the scroll area.
    let mut many = State::demo_scene("profiles");
    let template = many.profiles[0].clone();
    for index in 0..8 {
        let mut extra = template.clone();
        extra.name = format!("extra-{index}");
        many.profiles.push(extra);
    }
    let rt = runtime_with_size(many, true, (1240.0, 800.0));
    let (list_h, heights) = list_and_rows(&rt);
    assert!(list_h <= 361.0, "list passes the cap: list_h={list_h}");
    let rows_total: f32 = heights.iter().sum();
    assert!(
        rows_total > list_h,
        "a long list must overflow and scroll: rows_total={rows_total} list_h={list_h}"
    );
}

#[test]
fn session_menu_stays_inside_the_window_and_flips_when_short() {
    for (size, label) in [
        ((1240.0_f32, 800.0_f32), "tall"),
        ((1024.0, 600.0), "short"),
    ] {
        let rt = runtime_with_size(State::demo_scene("session-menu"), true, size);
        let popup = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("session-menu-popup"))
            .unwrap_or_else(|| panic!("{label}: session menu is not open"))
            .rect;
        assert!(
            popup[1] >= -1.0,
            "{label}: menu starts above the window: {popup:?}"
        );
        assert!(
            popup[1] + popup[3] <= size.1 + 1.0,
            "{label}: menu runs past the window bottom: {popup:?} window={size:?}"
        );
    }
}

#[test]
fn agent_delete_button_is_disabled_while_busy_or_without_a_removable_target() {
    use crate::state::AgentDialog;

    let mut rt = runtime(State::demo_scene("agents"), true);
    let research_index = rt
        .state
        .profiles
        .iter()
        .position(|row| row.name == "research")
        .unwrap();
    click(&mut rt, &format!("agent-row-{research_index}"));
    click(&mut rt, "agent-delete");
    assert!(rt.find("agent-delete-dialog").is_some());
    assert!(!element_disabled(&rt, "agent-delete-submit"));

    rt.update(|state, tx| {
        state.agent_manage_busy = true;
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_disabled(&rt, "agent-delete-submit"));
    assert!(
        rt.elements()
            .into_iter()
            .any(|element| element.text.as_deref() == Some("Deleting…")),
        "busy delete should label the button as in progress"
    );

    // A dialog left pointing at the default agent must not offer a button that only fails.
    rt.update(|state, tx| {
        state.agent_manage_busy = false;
        state.agent_dialog = AgentDialog::Delete;
        state.agent_dialog_target = Some("default".to_owned());
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(element_disabled(&rt, "agent-delete-submit"));
    let before = rt.state.profiles.len();
    click(&mut rt, "agent-delete-submit");
    assert_eq!(rt.state.profiles.len(), before);
    assert!(rt.state.agent_error.is_none());
}

#[test]
fn settings_and_agent_navigation_use_distinct_icons_and_one_escape_hint() {
    use crate::state::SettingsSection;
    let sections = [
        SettingsSection::Preferences,
        SettingsSection::Connection,
        SettingsSection::Models,
        SettingsSection::Updates,
        SettingsSection::Privacy,
        SettingsSection::KeybindingsNotifications,
        SettingsSection::LanguageBackup,
        SettingsSection::PluginsBilling,
        SettingsSection::Operations,
        SettingsSection::Billing,
        SettingsSection::System,
    ];
    let icons: Vec<*const rune::Icon> = sections
        .iter()
        .map(|section| crate::view::settings_nav_icon_for_test(*section) as *const rune::Icon)
        .collect();
    for (index, icon) in icons.iter().enumerate() {
        for other in &icons[index + 1..] {
            assert!(
                !std::ptr::eq(*icon, *other),
                "settings navigation icons must be unique: {:?} and {:?} share one",
                sections[index],
                sections[icons.iter().position(|i| std::ptr::eq(*i, *other)).unwrap()]
            );
        }
    }

    let mut settings = State::demo_scene("empty");
    settings.settings_open = true;
    let rt = runtime(settings, true);
    let escape_hints = rt
        .elements()
        .into_iter()
        .filter(|element| element.text.as_deref() == Some("Esc returns to the application"))
        .count();
    assert_eq!(escape_hints, 1, "settings should show one Escape hint");

    let agents = State::demo_scene("agents");
    let rt = runtime(agents, true);
    let texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text == "Esc returns to the application"),
        "agent configuration should use the same Escape hint"
    );
    assert!(
        !texts
            .iter()
            .any(|text| text == "Esc returns to application"),
        "the old Escape hint wording must be gone"
    );
}

#[test]
fn artifact_gallery_lists_previews_saves_files_and_rejects_bad_sources() {
    let fixture = include_bytes!("../../../fixtures/demo-cat.png");
    let mut rt = runtime(State::demo_scene("artifacts"), true);
    assert!(rt.find("right-sidebar-artifacts").is_some());
    assert!(rt.find("artifacts-title").is_some());
    assert!(rt.find("artifacts-count").is_some());
    assert!(rt.find("artifact-0").is_some());
    assert!(rt.find("artifact-0-name").is_some());
    assert!(rt.find("artifact-0-preview").is_some());
    assert!(rt.find("artifact-0-save").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("cat.jpg"), "{rendered}");
    assert!(rendered.contains("IMAGE · Assistant"), "{rendered}");
    assert!(
        rendered.contains("1 artifact from this session"),
        "{rendered}"
    );

    // Save the ready image artifact through the existing save path.
    let path = std::env::temp_dir().join(format!(
        "hermes-rune-artifact-test-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    click(&mut rt, "artifact-0-save");
    rt.resolve_file_dialog(Some(path.clone()))
        .expect("resolve artifact save dialog");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(std::fs::read(&path).expect("saved artifact"), fixture);
    assert!(
        rt.state
            .note
            .as_deref()
            .unwrap_or("")
            .contains("Image saved to")
    );
    let _ = std::fs::remove_file(&path);

    // Clicking the thumbnail opens the full image preview overlay.
    click(&mut rt, "artifact-0-preview");
    assert!(rt.state.image_viewer.is_some());
    rt.update(|s, tx| {
        s.close_image_viewer();
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.image_viewer.is_none());

    // Mixed artifacts: image, binary file, rejected unsafe source and missing/corrupt image.
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-session".to_owned());
    state.media.preload_fixture("/tmp/chart.png", fixture);
    state
        .media
        .insert_failed("/tmp/missing.png", "network secret detail".to_owned());
    state.timeline.apply_event(&GatewayEvent::new(
        "message.complete",
        Some("demo-runtime"),
        json!({
            "text": "Chart\nMEDIA:/tmp/chart.png\nReport\nMEDIA:/tmp/report.pdf\nBad\nMEDIA:ftp://example.test/evil.png\nMissing\nMEDIA:/tmp/missing.png"
        }),
    ));
    state.open_artifacts_tab();
    let mut rt = runtime(state, true);
    let artifacts = rt.state.session_artifacts();
    assert_eq!(artifacts.len(), 4, "{artifacts:?}");
    assert!(rt.find("right-sidebar-artifacts").is_some());
    assert!(rt.find("artifact-0-preview").is_some());
    assert!(rt.find("artifact-0-save").is_some());
    assert!(rt.find("artifact-1-file").is_some());
    assert!(rt.find("artifact-1-save").is_some());
    assert!(rt.find("artifact-2-rejected").is_some());
    assert!(rt.find("artifact-2-save").is_none());
    assert!(rt.find("artifact-3-error").is_some());
    assert!(rt.find("artifact-3-retry").is_some());
    assert!(rt.find("artifact-3-save").is_none());
    let text_for = |key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
            .unwrap_or_default()
    };
    assert!(
        text_for("artifact-1-file").contains("Binary artifact — preview disabled"),
        "{}",
        text_for("artifact-1-file")
    );
    let rejected_text = text_for("artifact-2-rejected");
    let rejected_name = text_for("artifact-2-name");
    assert!(
        rejected_text.contains("Unsupported artifact"),
        "{rejected_text}"
    );
    assert_eq!(rejected_name, "Unsupported artifact");
    assert!(
        !rejected_text.contains("ftp://"),
        "unsafe source leaked: {rejected_text}"
    );
    assert!(!rejected_text.contains("evil.png"));
    let error_text = text_for("artifact-3-error");
    assert_eq!(error_text, "Could not load image artifact.");
    assert!(!error_text.contains("network secret detail"));
    assert!(!text_for("artifact-3-name").contains("secret"));

    // Retrying a failed image clears the failed cache entry and shows loading again.
    click(&mut rt, "artifact-3-retry");
    assert!(rt.find("artifact-3-loading").is_some());
    assert!(
        matches!(
            rt.state.session_artifacts()[3].status,
            crate::state::ArtifactStatus::ImageLoading
        ),
        "{:?}",
        rt.state.session_artifacts()[3].status
    );

    // Empty state and opening the tab from the right-sidebar header.
    let mut state = State::demo_scene("empty");
    state.open_artifacts_tab();
    let empty = runtime(state, true);
    assert!(empty.find("artifacts-empty").is_some());
    assert!(empty.find("artifact-0").is_none());

    let mut empty = State::demo_scene("empty");
    empty.toggle_right_sidebar();
    let mut rt = runtime(empty, true);
    assert!(rt.find("right-sidebar-open-artifacts").is_some());
    click(&mut rt, "right-sidebar-open-artifacts");
    assert!(rt.find("right-sidebar-artifacts").is_some());
    assert!(rt.find("artifacts-empty").is_some());

    // Light theme renders the artifact panel.
    let light = runtime(State::demo_scene("artifacts"), false);
    assert!(light.find("right-sidebar-artifacts").is_some());
    assert!(light.find("artifact-0-preview").is_some());
}

#[test]
fn group_room_view_workspace_renders_header_members_transcript_threads_and_composer() {
    let mut rt = runtime(State::demo_scene("group-room"), true);
    for key in [
        "groups-panel",
        "group-room-workspace",
        "group-room-header",
        "group-room-back",
        "group-room-title",
        "group-room-binding",
        "group-room-members",
        "group-member-hermes",
        "group-member-reviewer",
        "group-member-scribe",
        "group-room-attention",
        "group-room-cycle",
        "group-room-transcript",
        "group-event-1",
        "group-event-2",
        "group-event-3",
        "group-event-6",
        "group-event-7",
        "group-event-8",
        "group-event-9",
        "group-event-10",
        "group-event-11",
        "group-event-12",
        "group-event-3-reply",
        "group-event-3-tools",
        "group-handoff-3-scribe",
        "group-composer",
        "group-composer-input",
        "group-composer-send",
        "group-composer-cycle",
        "group-composer-note",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(rt.find_by_role("log", "Transcript of Release room").is_ok());
    let reviewer = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("group-member-reviewer"))
        .expect("reviewer chip");
    assert_eq!(reviewer.role, "status");
    assert!(
        reviewer
            .label
            .as_deref()
            .unwrap_or("")
            .contains("Reviewer: working · terminal"),
        "{:?}",
        reviewer.label
    );
    let btn = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("group-event-3-reply"))
        .expect("reply button");
    assert_eq!(btn.role, "button");
    assert!(element_disabled(&rt, "group-composer-send"));
    for action in [
        "group-room-action-stop",
        "group-room-action-rename",
        "group-room-action-members",
        "group-room-action-settings",
        "group-room-action-disband",
    ] {
        assert!(rt.find(action).is_some(), "missing action `{action}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Release room",
        "default · demo · demo-release",
        "Hermes",
        "queued",
        "Reviewer",
        "working · terminal",
        "Scribe",
        "failed · provider_rate_limit",
        "1 approval waiting",
        "Round 2 of 3",
        "You",
        "Please review the release notes before we ship.",
        "Legacy Helper",
        "Earlier review note from a member who later left.",
        "On it — checking the checklist.",
        "Tools: terminal ok, read_file ok",
        "Scribe · Turn failed: provider_rate_limit",
        "Reviewer handed off to Scribe",
        "Assigned to Reviewer, Scribe",
        "Legacy Helper left the group chat",
        "Scribe joined the group chat",
        "Work limit reached",
        "Discussion continued",
        "Hermes gave this to Reviewer, Scribe",
        "Hermes · Turn deferred: The bot did not answer",
        "Up to 8 files · 15 MB each · 25 MB total",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in:{rendered}"
        );
    }

    // Reply sets the chip, thread id and @handle prefix; New message returns to a fresh thread.
    click(&mut rt, "group-event-3-reply");
    assert!(rt.find("group-reply-chip").is_some());
    assert!(rt.find("group-reply-thread").is_some());
    assert!(rt.find("group-thread-new-message").is_some());
    assert_eq!(
        rt.state.group_room_composer_thread_id().as_deref(),
        Some("thread-release")
    );
    assert_eq!(rt.state.group_composer_draft.text, "@reviewer ");
    let reply = rt.state.group_reply.clone().unwrap();
    assert_eq!(reply.author, "Reviewer");
    assert!(element_text(&rt, "group-reply-thread").contains("3 messages"));
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Replying to Reviewer"), "{rendered}");
    click(&mut rt, "group-thread-new-message");
    assert!(rt.state.group_reply.is_none());
    assert!(rt.find("group-reply-chip").is_none());

    // Reply to a user message, then cancel from the chip.
    click(&mut rt, "group-event-1-reply");
    assert_eq!(rt.state.group_reply.as_ref().unwrap().author, "You");
    click(&mut rt, "group-reply-cancel");
    assert!(rt.state.group_reply.is_none());
    assert!(rt.find("group-reply-chip").is_none());

    // Removed historical member can still be replied to in the same thread.
    click(&mut rt, "group-event-2-reply");
    let reply = rt.state.group_reply.clone().unwrap();
    assert_eq!(reply.author, "Legacy Helper");
    assert_eq!(reply.thread_id.as_deref(), Some("thread-release"));

    // Light theme renders the same workspace.
    let light = runtime(State::demo_scene("group-room"), false);
    assert!(light.find("group-room-workspace").is_some());
    assert!(light.find("group-room-transcript").is_some());
    assert!(light.find("group-event-1").is_some());
}

#[test]
fn group_room_view_workspace_renders_all_notices_unknown_events_and_state_banners() {
    let mut state = State::demo_scene("group-room");
    let mut feed = state.active_group_room_feed().unwrap();
    feed.events = vec![
    json!({
        "seq": 1, "event_id": "cron-digest", "room_id": "demo-release",
        "kind": "message.user",
        "payload": {"text": "Daily repository digest"},
        "actor": {"kind": "user", "id": "cron:daily", "display_name": "Morning digest"},
        "created_at": 1.0
    }),
    json!({
        "seq": 2, "event_id": "cancelled", "room_id": "demo-release",
        "kind": "turn.cancelled",
        "payload": {"member_id": "scribe", "discussion_event_id": "discuss-release"},
        "created_at": 2.0
    }),
    json!({
        "seq": 3, "event_id": "unavailable", "room_id": "demo-release",
        "kind": "member.unavailable",
        "payload": {"error": "prepare failed", "reason_code": "prepare_failed"},
        "created_at": 3.0
    }),
    json!({
        "seq": 4, "event_id": "stop", "room_id": "demo-release",
        "kind": "room.stop_requested", "payload": {}, "created_at": 4.0
    }),
    json!({
        "seq": 5, "event_id": "cap", "room_id": "demo-release",
        "kind": "room.activity",
        "payload": {"discussion_event_id": "discuss-release", "status": "bounded", "reason_code": "max_messages"},
        "created_at": 5.0
    }),
    json!({
        "seq": 6, "event_id": "settled", "room_id": "demo-release",
        "kind": "room.activity",
        "payload": {"discussion_event_id": "discuss-release", "status": "settled"},
        "created_at": 6.0
    }),
    json!({
        "seq": 7, "event_id": "disbanded", "room_id": "demo-release",
        "kind": "room.disbanded", "payload": {}, "created_at": 7.0
    }),
    json!({
        "seq": 8, "event_id": "lost", "room_id": "demo-release",
        "kind": "authority.lost", "payload": {}, "created_at": 8.0
    }),
    json!({
        "seq": 9, "event_id": "routed-all", "room_id": "demo-release",
        "kind": "room.routed",
        "payload": {"member_ids": [], "everyone": true, "fallback": false},
        "created_at": 9.0
    }),
    json!({
        "seq": 10, "event_id": "routed-fallback", "room_id": "demo-release",
        "kind": "room.routed",
        "payload": {"member_ids": [], "everyone": false, "fallback": true},
        "created_at": 10.0
    }),
    json!({
        "seq": 11, "event_id": "assignment-fallback", "room_id": "demo-release",
        "kind": "room.assignment",
        "payload": {"lead_member_id": "hermes", "member_ids": ["hermes"], "fallback": true},
        "created_at": 11.0
    }),
    json!({
        "seq": 12, "event_id": "ghost-message", "room_id": "demo-release",
        "kind": "message.member",
        "payload": {"text": "Ghost wrote this", "thread_id": "thread-ghost"},
        "actor": {"kind": "member", "id": "ghost", "display_name": "Ghost"},
        "created_at": 12.0
    }),
    json!({
        "seq": 13, "event_id": "raw-transport", "room_id": "demo-release",
        "kind": "transport.raw",
        "payload": {"secret": "raw transport text"},
        "created_at": 13.0
    }),
    json!({
        "seq": 14, "event_id": "failed-no-code", "room_id": "demo-release",
        "kind": "turn.failed",
        "payload": {"member_id": "reviewer", "error": "first line boom\nsecond line hidden"},
        "created_at": 14.0
    }),
    json!({
        "seq": 15, "event_id": "deferred-queued", "room_id": "demo-release",
        "kind": "turn.deferred",
        "payload": {"member_id": "scribe", "reason": "queued_expired"},
        "created_at": 15.0
    }),
    json!({
        "seq": 16, "event_id": "members", "room_id": "demo-release",
        "kind": "room.members_changed",
        "payload": {
            "previous_members": [
                {"member_id": "legacy", "display_name": "Legacy Helper", "handle": "legacy"},
                {"member_id": "hermes", "display_name": "Hermes", "handle": "hermes"}
            ],
            "members": [
                {"member_id": "hermes", "display_name": "Hermes", "handle": "hermes"},
                {"member_id": "reviewer", "display_name": "Reviewer", "handle": "reviewer"}
            ]
        },
        "created_at": 16.0
    }),
]
.into_iter()
.map(|value| serde_json::from_value::<hermes_protocol::GroupLogEvent>(value).unwrap())
.collect();
    if let Some(snapshot) = feed.snapshot.as_mut() {
        snapshot.driver_status = None;
        snapshot.room.disbanded_at = Some(99.0);
    }
    state.seed_group_room_feed_for_test(feed);
    let rt = runtime(state, true);
    for key in [
        "group-event-1-badge",
        "group-event-2-notice",
        "group-event-3-notice",
        "group-event-4-notice",
        "group-event-5-notice",
        "group-event-6-notice",
        "group-event-7-notice",
        "group-event-8-notice",
        "group-event-9-routed",
        "group-event-10-routed",
        "group-event-11-assignment",
        "group-event-12-author",
        "group-event-12-text",
        "group-event-15-notice",
        "group-event-16-removed-legacy",
        "group-event-16-added-reviewer",
        "group-room-driver-unavailable",
        "group-room-disbanded",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    assert!(
        rt.find("group-event-13").is_none(),
        "unknown transport event must not render a row"
    );
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Morning digest",
        "Scheduled",
        "Daily repository digest",
        "Scribe · Turn cancelled",
        "Member unavailable: prepare failed",
        "Stop requested",
        "Message limit reached",
        "Discussion settled",
        "This group chat was disbanded",
        "Room authority was lost",
        "Everyone was asked",
        "Routing fell back to everyone",
        "Hermes fell back to everyone",
        "Ghost",
        "Ghost wrote this",
        "Reviewer · Turn failed: first line boom",
        "Scribe · Turn deferred: queued_expired",
        "Legacy Helper left the group chat",
        "Reviewer joined the group chat",
        "Group chat driver is unavailable on this gateway.",
        "This group chat was disbanded.",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in:{rendered}"
        );
    }
    assert!(!rendered.contains("raw transport text"), "{rendered}");
    assert!(!rendered.contains("second line hidden"), "{rendered}");

    // Error state keeps the last good transcript, shows static timeout text + Refresh; Refresh clears it.
    let mut rt = runtime(State::demo_scene("group-room-error"), true);
    assert!(rt.find("group-room-read-error").is_some());
    assert!(rt.find("group-room-refresh").is_some());
    assert!(rt.find("group-event-1").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("bot's computer"), "{rendered}");
    click(&mut rt, "group-room-refresh");
    assert!(rt.find("group-room-read-error").is_none());
    assert!(rt.find("group-event-1").is_some());

    // Empty and loading states are explicit and distinct.
    let empty = runtime(State::demo_scene("group-room-empty"), true);
    assert!(empty.find("group-room-empty").is_some());
    assert!(empty.find("group-room-loading").is_none());
    assert!(empty.find("group-event-1").is_none());
    assert!(empty.find("group-room-read-error").is_none());
    let loading = runtime(State::demo_scene("group-room-loading"), true);
    assert!(loading.find("group-room-loading").is_some());
    assert!(loading.find("group-room-empty").is_none());

    // Stop requested remains visible until the gateway confirms no work remains.
    let mut stop = State::demo_scene("group-room");
    let mut feed = stop.active_group_room_feed().unwrap();
    if let Some(driver) = feed
        .snapshot
        .as_mut()
        .and_then(|snapshot| snapshot.driver_status.as_mut())
    {
        driver.counts.insert("stopping".to_owned(), 1);
    }
    stop.seed_group_room_feed_for_test(feed);
    let rt = runtime(stop, true);
    assert!(rt.find("group-composer-stop-requested").is_some());
}

#[test]
fn group_room_view_workspace_gates_header_actions_by_confirmed_methods() {
    let mut state = State::demo_scene("group-room");
    let assessment = hermes_protocol::assess_group_capabilities(&json!({
        "protocol_version": 2,
        "driver": true,
        "persistent_process": true,
        "authority_gateway_id": "install:demo",
        "features": ["room_identity", "monotonic_log"],
        "methods": ["groups.capabilities", "groups.list", "groups.state", "groups.log"],
        "max_log_limit": 500,
        "seatable_profiles": ["default"]
    }));
    state.seed_group_capabilities_status_for_test(crate::state::GroupCapabilitiesStatus::Ready(
        assessment,
    ));
    let rt = runtime(state, true);
    assert!(rt.find("group-room-workspace").is_some());
    for action in [
        "group-room-action-stop",
        "group-room-action-rename",
        "group-room-action-members",
        "group-room-action-settings",
        "group-room-action-disband",
    ] {
        assert!(
            rt.find(action).is_none(),
            "ungated group action `{action}` was shown"
        );
    }
    assert!(rt.find("group-composer-send").is_some());
    assert!(element_disabled(&rt, "group-composer-send"));
}

#[test]
fn group_room_controls_pending_scene_shows_cards_stop_continue_and_actions() {
    use hermes_protocol::GroupPendingActionKind;

    let rt = runtime(State::demo_scene("group-room-pending"), true);
    for key in [
        "group-room-workspace",
        "group-room-action-stop",
        "group-room-action-continue",
        "group-room-pending",
        "group-room-pending-heading",
        "group-pending-action-0",
        "group-pending-action-1",
        "group-pending-action-2",
        "group-pending-name-0",
        "group-pending-kind-0",
        "group-pending-command-0",
        "group-pending-description-0",
        "group-pending-approve-once-0",
        "group-pending-deny-0",
        "group-pending-retry-1",
        "group-pending-discard-2",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Needs attention · 3 pending actions",
        "Approval required",
        "Command: cargo test --workspace",
        "Description: Run the release check suite.",
        "Reviewer",
        "Retry turn",
        "Scribe",
        "Indeterminate turn",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in: {rendered}"
        );
    }
    let light = runtime(State::demo_scene("group-room-pending"), false);
    assert!(light.find("group-room-pending").is_some());
    assert!(light.find("group-pending-approve-once-0").is_some());

    // Retry removes the demo pending turn and shows a result notice.
    let mut rt = runtime(State::demo_scene("group-room-pending"), true);
    click(&mut rt, "group-pending-retry-1");
    assert_eq!(
        rt.state.group_pending_notice.as_deref(),
        Some("Retry requested.")
    );
    assert!(
        !rt.state
            .group_pending_actions()
            .iter()
            .any(|action| { action.kind == GroupPendingActionKind::Retry })
    );
    assert!(rt.find("group-pending-notice").is_some());
    assert!(rt.find("group-pending-discard-1").is_some());

    // Discard asks first, Cancel keeps the turn, Confirm removes it and logs cancellation.
    click(&mut rt, "group-pending-discard-1");
    assert!(rt.find("group-discard-confirm-card").is_some());
    click(&mut rt, "group-discard-cancel");
    assert!(rt.find("group-discard-confirm-card").is_none());
    assert!(
        rt.state
            .group_pending_actions()
            .iter()
            .any(|action| { action.kind == GroupPendingActionKind::Discard })
    );
    click(&mut rt, "group-pending-discard-1");
    click(&mut rt, "group-discard-confirm");
    assert_eq!(
        rt.state.group_pending_notice.as_deref(),
        Some("Turn discarded.")
    );
    assert!(rt.find("group-pending-action-1").is_none());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Turn cancelled"), "{rendered}");

    // Approval choices submit the exact offered choice and remove the demo card.
    click(&mut rt, "group-pending-approve-once-0");
    assert_eq!(
        rt.state.group_pending_notice.as_deref(),
        Some("Approval submitted: Allow once.")
    );
    assert!(rt.state.group_pending_actions().is_empty());
    assert!(rt.find("group-pending-action-0").is_none());
    assert!(rt.find("group-pending-notice").is_some());

    let mut deny = runtime(State::demo_scene("group-room-pending"), true);
    click(&mut deny, "group-pending-deny-0");
    assert_eq!(
        deny.state.group_pending_notice.as_deref(),
        Some("Approval submitted: Deny.")
    );
    assert!(deny.state.group_pending_actions().len() == 2);

    // Stop cancels the demo driver, appends a Stop requested entry and shows Stopped only then.
    let mut stop = runtime(State::demo_scene("group-room-pending"), true);
    click(&mut stop, "group-room-action-stop");
    assert!(stop.find("group-composer-stopped").is_some());
    assert!(stop.find("group-stop-result").is_some());
    assert!(stop.find("group-room-pending").is_none());
    assert!(stop.find("group-room-action-stop").is_none());
    let rendered = stop
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Stop requested"), "{rendered}");
    assert!(rendered.contains("Stopped."), "{rendered}");

    // Continue resumes the bounded discussion and hides its action once the log says continued.
    let mut cont = runtime(State::demo_scene("group-room-pending"), true);
    let before = cont.state.group_room_continue_discussion();
    assert_eq!(before.as_deref(), Some("discuss-release"));
    click(&mut cont, "group-room-action-continue");
    assert!(cont.find("group-room-action-continue").is_none());
    assert!(cont.find("group-continue-notice").is_some());
    assert!(cont.state.group_room_continue_discussion().is_none());
    let rendered = cont
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Discussion continued"), "{rendered}");
}

#[test]
fn group_room_controls_pending_cards_respect_method_gates_opaque_details_and_errors() {
    use hermes_protocol::GroupPendingActionKind;

    // Advertised methods but opaque approval details: Refresh replaces Allow once; Deny stays safe.
    let mut state = State::demo_scene("group-room-pending");
    state.seed_group_capabilities_status_for_test(crate::state::GroupCapabilitiesStatus::Ready(
        hermes_protocol::assess_group_capabilities(&json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": true,
            "authority_gateway_id": "install:demo",
            "features": ["room_identity", "monotonic_log"],
            "methods": ["groups.capabilities", "groups.list", "groups.state", "groups.log", "groups.stop", "groups.retry", "groups.approve"],
            "max_log_limit": 500
        })),
    ));
    let mut feed = state.active_group_room_feed().unwrap();
    let driver = feed
        .snapshot
        .as_mut()
        .unwrap()
        .driver_status
        .as_mut()
        .unwrap();
    let approval = driver
        .pending_actions
        .iter_mut()
        .find(|action| action.kind == GroupPendingActionKind::Approval)
        .unwrap();
    approval.approval.as_mut().unwrap().command = None;
    approval.approval.as_mut().unwrap().description = Some("Run something opaque".to_owned());
    state.seed_group_room_feed_for_test(feed);
    state.group_pending_error = Some("Gateway refused that action.".to_owned());
    let rt = runtime(state, true);
    assert!(rt.find("group-pending-approve-once-0").is_none());
    assert!(rt.find("group-pending-deny-0").is_some());
    assert!(rt.find("group-pending-refresh-0").is_some());
    assert!(rt.find("group-pending-retry-1").is_some());
    // Discard is not advertised, so the discard card offers neither Discard nor Retry.
    assert!(rt.find("group-pending-discard-2").is_none());
    assert!(rt.find("group-pending-retry-2").is_none());
    assert!(rt.find("group-pending-error").is_some());

    // Malformed method list: only safe Deny remains; Retry/Discard/Allow are hidden.
    let mut unknown = State::demo_scene("group-room-pending");
    unknown.seed_group_capabilities_status_for_test(crate::state::GroupCapabilitiesStatus::Ready(
        hermes_protocol::assess_group_capabilities(&json!({
            "protocol_version": 2,
            "driver": true,
            "persistent_process": true,
            "authority_gateway_id": "install:demo",
            "methods": "unreadable"
        })),
    ));
    let rt = runtime(unknown, true);
    assert!(rt.find("group-pending-deny-0").is_some());
    assert!(rt.find("group-pending-approve-once-0").is_none());
    assert!(rt.find("group-pending-retry-1").is_none());
    assert!(rt.find("group-pending-discard-2").is_none());

    // No offered choice renders neither approval button.
    let mut no_choice = State::demo_scene("group-room-pending");
    let mut feed = no_choice.active_group_room_feed().unwrap();
    let approval = feed
        .snapshot
        .as_mut()
        .unwrap()
        .driver_status
        .as_mut()
        .unwrap()
        .pending_actions
        .iter_mut()
        .find(|action| action.kind == GroupPendingActionKind::Approval)
        .unwrap();
    approval.approval.as_mut().unwrap().choices.clear();
    no_choice.seed_group_room_feed_for_test(feed);
    let rt = runtime(no_choice, true);
    assert!(rt.find("group-pending-no-choices-0").is_some());
    assert!(rt.find("group-pending-approve-once-0").is_none());
    assert!(rt.find("group-pending-deny-0").is_none());
}

#[test]
fn group_content_safety_headless_room_and_archived_preview() {
    let mut rt = runtime_with_size(
        State::demo_scene("group-room-safety"),
        true,
        (1240.0, 1600.0),
    );
    assert!(rt.find("group-event-13").is_some());
    assert!(rt.find("group-event-13-text").is_some());
    assert!(rt.take_url_requests().is_empty());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "<script>alert('xss')</script>",
        "<img src=x onerror=alert(1)>",
        "Remote <img src=x onerror=alert(3)>",
        "javascript:alert(1)",
        "MEDIA reference · not loaded in group chats",
        "MEDIA:/tmp/remote-secret.png",
        "Image · not loaded in group chats",
        "![remote](https://example.com/image.png)",
        "Inline",
        "Link blocked: Images in group messages are not loaded.",
        "Directive ::plugin · not executed in group chats",
        "::plugin{name=\"evil\" grant=\"peer-grant\"}",
        "mermaid · source only",
        "svg · source only",
        "listing · source only",
        "Link blocked: Local file and app links stay inactive in group chats.",
        "Link blocked: Private, loopback, link-local and mapped network addresses are blocked in group chats.",
        "Link blocked: Links containing credentials are blocked in group chats.",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in: {rendered}"
        );
    }
    // Only the explicit public URL becomes a link; images/MEDIA/paths/directives stay inert.
    let links: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|element| element.role == "link" && element.path.contains("group-event-13"))
        .collect();
    assert_eq!(links.len(), 1, "unexpected links: {links:?}");
    assert!(
        links[0]
            .help
            .as_deref()
            .is_some_and(|help| help == "https://example.com/docs")
            || links[0]
                .text
                .as_deref()
                .is_some_and(|text| text.contains("https://example.com/docs")),
        "unexpected public link: {:?}",
        links[0]
    );
    assert!(rt.elements().iter().all(|element| {
        element.help.as_deref() != Some("Open Mermaid diagram full size")
            && !element
                .label
                .as_deref()
                .is_some_and(|label| label.starts_with("Plugin directive"))
    }));
    rt.click_by_role("link", "https://example.com/docs");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.take_url_requests().is_empty(),
        "a room link waits for confirmation"
    );
    assert_eq!(
        rt.state.pending_external_link.as_deref(),
        Some("https://example.com/docs")
    );

    // The same safe renderer covers gateway-backed read-only archived history.
    let mut archived = runtime_with_size(State::demo_scene("empty"), true, (1240.0, 1600.0));
    click(&mut archived, "session-archive-toggle");
    click(&mut archived, "archived-session-preview-0");
    archived.update(|state, tx| {
        if let Some(preview) = state.archived_preview.as_mut() {
            preview.messages = vec![(
                "assistant".to_owned(),
                crate::state::DEMO_GROUP_SAFETY_MESSAGE.to_owned(),
            )];
        }
        tx.instant();
    });
    archived.frame(1.0 / 60.0);
    assert!(
        archived
            .find("archived-preview-message-0-content")
            .is_some()
    );
    let archived_text = archived
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(archived_text.contains("<script>alert('xss')</script>"));
    assert!(archived_text.contains("Image · not loaded in group chats"));
    assert!(
        archived_text
            .contains("Link blocked: Local file and app links stay inactive in group chats.")
    );
    assert_eq!(
        archived
            .elements()
            .into_iter()
            .filter(|element| {
                element.role == "link" && element.path.contains("archived-preview-message-0")
            })
            .count(),
        1
    );
    archived.click_by_role("link", "https://example.com/docs");
    archived.frame(1.0 / 60.0);
    assert!(
        archived.take_url_requests().is_empty(),
        "an archived link waits for confirmation"
    );
    assert_eq!(
        archived.state.pending_external_link.as_deref(),
        Some("https://example.com/docs")
    );

    // Light theme renders the same safe content.
    let mut light_state = State::demo_scene("group-room-safety");
    light_state.appearance = Some(false);
    let light = runtime(light_state, false);
    assert!(light.find("group-event-13-text").is_some());
    let light_text = light
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(light_text.contains("<script>alert('xss')</script>"));
    assert!(light_text.contains("mermaid · source only"));
}

#[test]
fn agent_sidebar_scrolls_active_section_into_view_with_bottom_room() {
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing `{key}`"))
            .rect
    }
    fn assert_revealed(rt: &Runtime<State>, active_key: &str) {
        let scroll = rect(rt, "agent-sidebar-scroll");
        let active = rect(rt, active_key);
        assert!(
            active[1] >= scroll[1] - 0.5 && active[1] + active[3] <= scroll[1] + scroll[3] + 0.5,
            "active `{active_key}` {active:?} is not fully inside sidebar viewport {scroll:?}"
        );
        assert!(
            active[1] + active[3] <= scroll[1] + scroll[3] - 0.5,
            "active `{active_key}` {active:?} touches the bottom edge of {scroll:?}"
        );
    }

    for (scene, active_key) in [
        ("agent-skills", "agent-tab-skills"),
        ("agent-toolsets", "agent-tab-toolsets"),
        ("agent-mcp", "agent-tab-mcp"),
    ] {
        let mut rt = runtime(State::demo_scene(scene), true);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert_revealed(&rt, active_key);
        // Search and New agent remain visible and usable above the scroll region.
        let sidebar = rect(&rt, "agent-sidebar");
        let search = rect(&rt, "agent-search");
        let create = rect(&rt, "agent-create");
        for (name, rect) in [("search", search), ("new agent", create)] {
            assert!(
                rect[1] >= sidebar[1] && rect[1] + rect[3] <= sidebar[1] + sidebar[3],
                "{name} {rect:?} left the sidebar {sidebar:?}"
            );
        }
        // Light theme uses the same scroll reveal.
        let mut light = runtime(State::demo_scene(scene), false);
        for _ in 0..4 {
            light.frame(1.0 / 60.0);
        }
        assert_revealed(&light, active_key);
    }

    // Switching sections by clicking a visible tab scrolls the new active tab into view.
    let mut rt = runtime(State::demo_scene("agent-skills"), true);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    click(&mut rt, "agent-tab-toolsets");
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.agent_section, crate::state::AgentSection::Toolsets);
    assert_revealed(&rt, "agent-tab-toolsets");

    // Programmatic section changes (for example opening a config section) also reveal it.
    rt.update(|s, tx| {
        s.set_agent_section(crate::state::AgentSection::McpServers);
        tx.instant();
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert_revealed(&rt, "agent-tab-mcp");
}

#[test]
fn group_room_send_composer_states_journal_reload_retry_and_demo_delivery() {
    // Demo delivery: empty draft disables Send; typing enables it and Send appends our message.
    let mut rt = runtime(State::demo_scene("group-room"), true);
    assert!(rt.find("group-composer-send").is_some());
    assert!(element_disabled(&rt, "group-composer-send"));
    rt.update(|s, tx| {
        s.group_composer_draft = rune::TextEdit::new("Hello from the room");
        tx.instant();
    });
    rt.frame(1.0 / 60.0);
    assert!(!element_disabled(&rt, "group-composer-send"));
    click(&mut rt, "group-composer-send");
    assert!(rt.state.group_composer_draft.text.is_empty());
    assert_eq!(rt.state.group_send_notice.as_deref(), Some("Message sent."));
    let feed = rt.state.active_group_room_feed().unwrap();
    assert_eq!(
        feed.events
            .last()
            .and_then(|event| event.payload.get("text"))
            .and_then(|text| text.as_str()),
        Some("Hello from the room")
    );
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Hello from the room"), "{rendered}");
    assert!(rendered.contains("Message sent."), "{rendered}");

    // Sending blocks input and Send; the busy status is explicit.
    let mut state = State::demo_scene("group-room");
    state.group_composer_draft = rune::TextEdit::new("Sending now");
    state.group_send_busy = true;
    let rt = runtime(state, true);
    assert!(rt.find("group-send-busy").is_some());
    assert!(element_disabled(&rt, "group-composer-send"));
    assert!(element_disabled(&rt, "group-composer-input"));
    assert!(rt.find("group-send-retry").is_none());

    // Unreadable journal blocks Send with only an explicit reload; draft text is retained.
    let mut state = State::demo_scene("group-room");
    state.group_composer_draft = rune::TextEdit::new("Keep my text");
    state.group_send_journal_error =
        Some(crate::group_send::GROUP_SEND_JOURNAL_UNREADABLE.to_owned());
    let mut rt = runtime(state, true);
    assert!(rt.find("group-send-journal-error").is_some());
    assert!(rt.find("group-send-journal-reload").is_some());
    assert!(element_disabled(&rt, "group-composer-send"));
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Saved group message is unreadable."),
        "{rendered}"
    );
    click(&mut rt, "group-send-journal-reload");
    assert!(rt.state.group_send_journal_error.is_none());
    assert!(rt.find("group-send-journal-error").is_none());
    assert!(!element_disabled(&rt, "group-composer-send"));
    assert_eq!(rt.state.group_composer_draft.text, "Keep my text");

    // Retained intent shows Retry and error below the composer while Send stays blocked.
    let mut state = State::demo_scene("group-room");
    let binding = state.selected_group_room.clone().unwrap();
    let intent = crate::group_send::GroupSendIntent {
        binding: crate::group_send::GroupSendBinding {
            connection_id: binding.connection_id.clone(),
            profile: binding.profile.clone(),
            room_id: binding.room_id.clone(),
        },
        params: crate::group_send::GroupSendParams {
            room_id: binding.room_id.clone(),
            event_id: "evt-retained".to_owned(),
            payload: json!({"text": "Retry me", "thread_id": "evt-retained"}),
        },
        attempts: Some(1),
        handed_back: false,
    };
    state.group_composer_draft = rune::TextEdit::new("Retry me");
    state.seed_group_send_intent_for_test(Some(intent));
    state.group_send_error = Some(
        "Message delivery could not be confirmed. Retry safely resends the same message."
            .to_owned(),
    );
    let rt = runtime(state, true);
    assert!(rt.find("group-send-retry").is_some());
    assert!(rt.find("group-composer-send-error").is_some());
    assert!(element_disabled(&rt, "group-composer-send"));
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Retry safely resends"), "{rendered}");

    // A handed-back intent restores its draft + thread for editing and lets Send replace it.
    let mut state = State::demo_scene("group-room");
    let binding = state.selected_group_room.clone().unwrap();
    let intent = crate::group_send::GroupSendIntent {
        binding: crate::group_send::GroupSendBinding {
            connection_id: binding.connection_id.clone(),
            profile: binding.profile.clone(),
            room_id: binding.room_id.clone(),
        },
        params: crate::group_send::GroupSendParams {
            room_id: binding.room_id.clone(),
            event_id: "evt-handed".to_owned(),
            payload: json!({"text": "Edited draft", "thread_id": "thread-saved"}),
        },
        attempts: Some(0),
        handed_back: true,
    };
    state.group_composer_draft = rune::TextEdit::new("Edited draft");
    state.group_send_thread_id = Some("thread-saved".to_owned());
    state.seed_group_send_intent_for_test(Some(intent));
    let mut rt = runtime(state, true);
    assert!(rt.find("group-send-retry").is_none());
    assert!(!element_disabled(&rt, "group-composer-send"));
    assert_eq!(
        rt.state.group_room_composer_thread_id().as_deref(),
        Some("thread-saved")
    );
    click(&mut rt, "group-composer-send");
    assert!(
        rt.state
            .group_send_notice
            .as_deref()
            .unwrap_or("")
            .contains("Message sent")
    );
}

#[test]
fn archived_preview_offers_older_messages_only_when_the_gateway_has_more() {
    let state_with = |has_more: bool, older_error: Option<&str>| {
        let mut state = State::demo_scene("empty");
        state.archived_preview = Some(crate::state::ArchivedPreview {
            id: "demo-old".to_owned(),
            loading: false,
            error: None,
            messages: vec![("user".to_owned(), "older question".to_owned())],
            has_more,
            next_cursor: has_more.then(|| "cursor-1".to_owned()),
            loading_older: false,
            older_error: older_error.map(str::to_owned),
        });
        state
    };

    let mut rt = runtime(state_with(false, None), true);
    click(&mut rt, "session-archive-toggle");
    assert!(rt.find("archived-preview-panel").is_some());
    assert!(
        rt.find("archived-preview-load-older").is_none(),
        "a finished transcript offers no older page"
    );

    let mut rt = runtime(
        state_with(true, Some("Could not load older messages: offline")),
        true,
    );
    click(&mut rt, "session-archive-toggle");
    assert!(rt.find("archived-preview-load-older").is_some());
    assert!(rt.find("archived-preview-older-error").is_some());
}

#[test]
fn archived_session_preview_is_read_only_and_closes_without_selecting() {
    let state = State::demo_scene("empty");
    let mut rt = runtime(state, true);
    let selected_before = rt.state.selected.clone();
    click(&mut rt, "session-archive-toggle");
    assert!(rt.find("archived-session-preview-0").is_some());
    click(&mut rt, "archived-session-preview-0");
    assert!(rt.find("archived-preview-panel").is_some());
    assert!(rt.find("archived-preview-message-0").is_some());
    assert!(
        rt.find("archived-preview-panel").is_some() && rt.find("archived-restore-panel").is_none(),
        "preview and restore confirmation are separate panels"
    );
    assert_eq!(
        rt.state.selected, selected_before,
        "preview must not select the session"
    );
    click(&mut rt, "archived-preview-close");
    assert!(rt.find("archived-preview-panel").is_none());
    assert_eq!(rt.state.selected, selected_before);
}

#[test]
fn operations_messaging_panel_renders_platforms_empty_error_and_light_theme() {
    let rt = runtime(State::demo_scene("operations-messaging"), true);
    for key in [
        "messaging-panel",
        "messaging-summary",
        "messaging-platform-0",
        "messaging-platform-0-name",
        "messaging-platform-0-status",
        "messaging-platform-0-mode",
        "messaging-platform-0-activity",
        "messaging-platform-0-counts",
        "messaging-platform-1",
        "messaging-platform-1-status",
        "messaging-platform-2",
    ] {
        assert!(rt.find(key).is_some(), "missing `{key}`");
    }
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "Messaging · 3 platform(s)",
        "Telegram",
        "Connected",
        "Discord",
        "Disconnected",
        "Mode: gateway",
        "Last activity: 2026-12-25T09:14:02Z",
        "14 conversation(s) · 2 channel(s)",
        "Slack",
        "Mode: socket",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in: {rendered}"
        );
    }
    assert!(!rendered.contains("demo-secret-messaging"), "{rendered}");

    let light = runtime(State::demo_scene("operations-messaging"), false);
    assert!(light.find("messaging-panel").is_some());
    assert!(light.find("messaging-platform-0").is_some());

    let mut empty = State::demo_scene("empty");
    empty.settings_open = true;
    empty.set_settings_section(crate::state::SettingsSection::Operations);
    empty.select_operations_module(hermes_protocol::OperationalModule::Messaging);
    empty.operations_data = Some(serde_json::json!({"module": "messaging", "platforms": []}));
    let empty = runtime(empty, true);
    assert!(empty.find("messaging-empty").is_some());
    assert!(empty.find("messaging-platform-0").is_none());

    let mut loading = State::demo_scene("empty");
    loading.settings_open = true;
    loading.set_settings_section(crate::state::SettingsSection::Operations);
    loading.operations_module = hermes_protocol::OperationalModule::Messaging;
    loading.operations_loading = true;
    let loading = runtime(loading, true);
    assert!(loading.find("operations-loading").is_some());
    assert!(loading.find("messaging-panel").is_none());

    let mut error = State::demo_scene("empty");
    error.settings_open = true;
    error.set_settings_section(crate::state::SettingsSection::Operations);
    error.select_operations_module(hermes_protocol::OperationalModule::Messaging);
    error.operations_data = None;
    error.operations_loading = false;
    error.operations_error = Some("Could not load Messaging: gateway offline".to_owned());
    let mut error = runtime(error, true);
    assert!(error.find("operations-error").is_some());
    assert!(error.find("messaging-panel").is_none());
    assert!(error.find("operations-refresh").is_some());
    error.update(|s, tx| {
        s.refresh_operations_module();
        tx.instant();
    });
    error.frame(1.0 / 60.0);
    assert!(error.find("operations-error").is_none());
    assert!(error.find("messaging-panel").is_some());
}

#[test]
fn sidebar_project_selector_filters_sessions_and_shows_an_empty_project() {
    let mut state = State::demo_scene("empty");
    let first = state.sessions[0].id.clone();
    let total = state.sessions.len();
    let tree: hermes_protocol::ProjectsTreeResult = serde_json::from_value(serde_json::json!({
        "projects": [
            {"id": "alpha", "label": "Alpha", "previewSessions": [{"id": first}]},
            {"id": "beta", "label": "Beta", "previewSessions": []}
        ]
    }))
    .expect("tree");
    state.projects_tree = Some(tree);
    let mut rt = runtime(state, true);
    assert!(rt.find("project-filter").is_some());
    assert!(rt.find("project-filter-empty").is_none());

    click(&mut rt, "project-filter-0");
    assert_eq!(rt.state.selected_sidebar_project(), Some("alpha"));
    assert_eq!(rt.state.visible_sessions().len(), 1);

    click(&mut rt, "project-filter-1");
    assert!(
        rt.find("project-filter-empty").is_some(),
        "an empty project explains itself"
    );

    click(&mut rt, "project-filter-all");
    assert_eq!(rt.state.visible_sessions().len(), total);
    assert!(rt.find("project-filter-empty").is_none());
}

#[test]
fn sidebar_project_selector_is_hidden_without_a_project_tree() {
    let state = State::demo_scene("empty");
    let rt = runtime(state, true);
    assert!(
        rt.find("project-filter").is_none(),
        "older gateways keep the flat list"
    );
}

#[test]
fn operations_capabilities_panel_renders_fields_features_and_empty_state() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Capabilities);
    state.operations_data = Some(serde_json::json!({
        "version": "0.9.1",
        "features": {"sessions.pin": true, "exports": false}
    }));
    let rt = runtime(state, true);
    assert!(rt.find("capabilities-panel").is_some());
    assert!(rt.find("capabilities-feature-0").is_some());
    assert!(rt.find("capabilities-feature-1").is_some());
    assert!(rt.find("capabilities-features-empty").is_none());

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Capabilities);
    state.operations_data = Some(serde_json::json!({"version": "0.9.1"}));
    let rt = runtime(state, true);
    assert!(rt.find("capabilities-features-empty").is_some());
}

#[test]
fn operations_webhooks_panel_renders_endpoints_and_empty_state() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Webhooks);
    state.operations_data = Some(serde_json::json!({"webhooks": [
        {"name": "github-push", "direction": "inbound", "enabled": true}
    ]}));
    let rt = runtime(state, true);
    assert!(rt.find("webhooks-panel").is_some());
    assert!(rt.find("webhook-endpoint-0").is_some());
    assert!(rt.find("webhooks-empty").is_none());

    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Webhooks);
    state.operations_data = Some(serde_json::json!({"webhooks": []}));
    let rt = runtime(state, true);
    assert!(rt.find("webhooks-empty").is_some());
}

#[test]
fn operations_card_content_stays_inside_right_and_bottom_edges() {
    fn rect_of(rt: &Runtime<State>, key: &str) -> Option<[f32; 4]> {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.rect)
    }

    use hermes_protocol::OperationalModule;
    for (width, height) in [(1240.0_f32, 800.0_f32), (1024.0, 720.0)] {
        for module in [
            OperationalModule::Cron,
            OperationalModule::UsageBilling,
            OperationalModule::Logs,
        ] {
            let mut state = State::demo_scene("empty");
            state.settings_open = true;
            state.settings_section = crate::state::SettingsSection::Operations;
            state.select_operations_module(module);
            let rt = runtime_with_size(state, true, (width, height));
            let card = rect_of(&rt, "settings-card-operations")
                .unwrap_or_else(|| panic!("missing Operations card at {width}x{height}"));
            let mut keys = vec!["operations-refresh"];
            if module == OperationalModule::Logs {
                keys.extend(["operations-logs-prev", "operations-logs-next"]);
            }
            for key in keys {
                let Some(child) = rect_of(&rt, key) else {
                    panic!("missing `{key}` for {module:?} at {width}x{height}");
                };
                assert!(
                    child[0] + child[2] <= card[0] + card[2] + 1.0,
                    "{key} crosses the right edge at {width}x{height} ({module:?}): child={child:?} card={card:?}"
                );
                assert!(
                    child[1] + child[3] <= card[1] + card[3] + 1.0,
                    "{key} crosses the bottom edge at {width}x{height} ({module:?}): child={child:?} card={card:?}"
                );
            }
        }
    }
}

#[test]
fn chat_code_block_copy_puts_exact_code_on_clipboard() {
    let state = State::demo_scene("demo");
    let mut rt = runtime(state, true);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.frame(1.0 / 60.0);

    // The demo reply's rust fence, copied verbatim: no trailing newline, no fence markers.
    let expected = "let target = resolve_target(&Endpoint::LocalAttach { hermes_bin: None })?;\nlet mut connection = GatewayClient::connect(target, ClientIdentity::default())?;";
    let candidates: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| {
            key.ends_with("-copy") && !key.starts_with("approval") && !key.starts_with("copy-entry")
        })
        .collect();
    assert!(
        !candidates.is_empty(),
        "no chat code block copy button was rendered"
    );

    let mut copied = false;
    for key in &candidates {
        click(&mut rt, key);
        if clipboard.text().as_deref().map(String::as_str) == Some(expected) {
            copied = true;
            break;
        }
    }
    assert!(
        copied,
        "no copy button copied the fence exactly; candidates: {candidates:?}; clipboard: {:?}",
        clipboard.text().as_deref()
    );
}

#[test]
fn model_picker_list_stays_inside_the_popover_and_signals_overflow_with_a_scroll_bar() {
    fn rect_of(rt: &Runtime<State>, key: &str) -> Option<[f32; 4]> {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.rect)
    }

    let mut rt = runtime(State::demo_scene("demo"), true);
    click(&mut rt, "model-pill");
    let picker = rect_of(&rt, "model-picker").expect("model picker");
    let list = rect_of(&rt, "model-list-scroll").expect("model list viewport");
    assert!(
        list[0] >= picker[0] - 1.0
            && list[0] + list[2] <= picker[0] + picker[2] + 1.0
            && list[1] + list[3] <= picker[1] + picker[3] + 1.0,
        "list {list:?} escapes picker {picker:?}"
    );

    // The demo list overflows its 330 px viewport, so the bar must be drawn and its thumb must be
    // shorter than the track: that is the scroll signal that sits next to the cut last row.
    let inside = |r: [f32; 4]| {
        r[0] >= list[0]
            && r[0] + r[2] <= list[0] + list[2] + 1.0
            && r[1] >= list[1]
            && r[1] + r[3] <= list[1] + list[3] + 1.0
    };
    let track = rt
        .elements()
        .into_iter()
        .filter(|element| element.key.as_deref() == Some("scroll-bar") && inside(element.rect))
        .map(|element| element.rect)
        .next()
        .expect("scroll bar on the model list");
    let thumb = rt
        .elements()
        .into_iter()
        .filter(|element| element.key.as_deref() == Some("thumb") && inside(element.rect))
        .map(|element| element.rect)
        .next()
        .expect("scroll thumb on the model list");
    assert!(
        track[0] >= list[0] + list[2] - 16.0 && track[0] + track[2] <= list[0] + list[2] + 1.0,
        "scroll bar {track:?} sits outside the list's right edge {list:?}"
    );
    assert!(
        thumb[3] < track[3] - 1.0,
        "thumb {thumb:?} fills the track {track:?}: the list does not signal overflow"
    );
}

#[test]
fn operations_logs_live_tail_toggle_renders_off_and_is_disabled_in_demo() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Logs);
    let rt = runtime(state, true);
    assert!(rt.find("operations-logs-tail").is_some());
    assert!(rt.find("operations-logs-tail-state").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Live tail: off"), "{rendered}");
}

#[test]
fn billing_settings_path_renders_usage_cards_with_equal_heights() {
    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element `{key}`"))
            .rect
    }

    for width in [1240.0_f32, 1024.0] {
        let mut state = State::demo_scene("empty");
        state.settings_open = true;
        state.set_settings_section(crate::state::SettingsSection::Billing);
        // Demo fills billing_data and usage_billing, the same data Settings → Billing renders.
        state.refresh_billing_page();
        let rt = runtime_with_size(state, true, (width, 2400.0));
        assert!(
            rt.find("settings-card-billing").is_some(),
            "{width}: billing card"
        );
        let row = rect(&rt, "usage-billing-cards");
        let keys = [
            "usage-billing-card-tokens",
            "usage-billing-card-cost",
            "usage-billing-card-plan",
        ];
        let cards: Vec<[f32; 4]> = keys.iter().map(|key| rect(&rt, key)).collect();
        for (index, card) in cards.iter().enumerate() {
            assert!(
                card[0] >= row[0] - 1.0 && card[0] + card[2] <= row[0] + row[2] + 1.0,
                "{width}: card {index} leaves the row horizontally: card={card:?} row={row:?}"
            );
        }
        let first_line: Vec<&[f32; 4]> = cards
            .iter()
            .filter(|card| (card[1] - cards[0][1]).abs() < 1.0)
            .collect();
        for card in &first_line {
            assert!(
                (card[3] - first_line[0][3]).abs() < 1.0,
                "{width}: cards on one line must have equal heights: {first_line:?}"
            );
        }
        if width >= 1100.0 {
            assert_eq!(
                first_line.len(),
                3,
                "{width}: wide layout keeps all cards on one line"
            );
        }

        // The raw key/value list under the cards: a long key must end before its value starts.
        let elements = rt.elements();
        let key = "subscription.status.credits_remaining_usd";
        let key_rect = elements
            .iter()
            .find(|element| element.text.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{width}: raw key `{key}` is not rendered"))
            .rect;
        let value_rect = elements
            .iter()
            .filter(|element| element.text.as_deref() == Some("12.45"))
            .map(|element| element.rect)
            .filter(|rect| (rect[1] - key_rect[1]).abs() < 2.0)
            .min_by(|a, b| a[0].total_cmp(&b[0]))
            .unwrap_or_else(|| panic!("{width}: value for `{key}` is not on its line"));
        assert!(
            key_rect[0] + key_rect[2] <= value_rect[0] + 1.0,
            "{width}: key overlaps its value: key={key_rect:?} value={value_rect:?}"
        );
        // A 12 px mono glyph is about 7.2 px wide; the key must fit its column without truncation.
        let needed = key.chars().count() as f32 * 7.2;
        assert!(
            needed <= key_rect[2] + 1.0,
            "{width}: key needs ~{needed} px but its column is {} px",
            key_rect[2]
        );
    }
}

#[test]
fn clarify_question_renders_backtick_spans_as_code_without_literal_backticks() {
    let mut state = State::demo_scene("clarify");
    state
        .pending_clarify
        .as_mut()
        .expect("demo clarify")
        .questions[0]
        .question = "Run `cargo test` before merging?".to_owned();
    let rt = runtime(state, true);
    assert!(rt.find("clarify-question-0").is_some());
    let rendered = rt
        .elements()
        .iter()
        .filter_map(|element| element.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Run cargo test before merging?"),
        "{rendered}"
    );
    assert!(
        !rendered.contains('`'),
        "literal backticks leaked: {rendered}"
    );
}

#[test]
fn signin_card_lists_discovered_regions_and_asks_for_an_agent_only_for_portal_regions() {
    let mut state = State::demo_scene("signin-oauth");
    let row = hermes_protocol::CloudRegionEndpoint {
        id: "eu-west".to_owned(),
        label: "EU West".to_owned(),
        base_url: "https://eu.portal.example".to_owned(),
        client_id: "eu-client".to_owned(),
        kind: hermes_protocol::CloudRegionKind::Portal,
        supports_socket_ticket: false,
    };
    state
        .sign_in
        .as_mut()
        .expect("sign-in card")
        .apply_cloud_region_discovery(vec![row]);
    let mut rt = runtime(state, true);
    assert!(rt.find("signin-cloud-region-eu-west").is_some());
    assert!(rt.find("signin-cloud-regions-refresh").is_some());
    assert!(
        rt.find("signin-cloud-agent").is_none(),
        "gateway region needs no agent"
    );

    click(&mut rt, "signin-cloud-region-eu-west");
    assert!(
        rt.find("signin-cloud-agent").is_some(),
        "Portal region asks for an agent id"
    );

    // No running app in tests: refresh reports why instead of loading silently.
    click(&mut rt, "signin-cloud-regions-refresh");
    assert!(rt.find("signin-cloud-regions-error").is_some());
    assert!(rt.find("signin-cloud-regions-loading").is_none());
}

#[test]
fn composer_hint_shrinks_with_the_composer_width() {
    use crate::view::{ComposerHint, composer_hint_mode};
    // Measured at the default model: the full hint needs about 840 px of frame with `Demo mode`,
    // the short one about 640 px.
    assert_eq!(composer_hint_mode(600.0, "Demo mode"), ComposerHint::Hidden);
    assert_eq!(composer_hint_mode(760.0, "Demo mode"), ComposerHint::Short);
    assert_eq!(composer_hint_mode(880.0, "Demo mode"), ComposerHint::Full);
    // A longer status takes its room from the hint.
    assert_eq!(
        composer_hint_mode(880.0, "Turn in progress"),
        ComposerHint::Short
    );
    // Without any status the full hint fits sooner.
    assert_eq!(composer_hint_mode(800.0, ""), ComposerHint::Full);
}

#[test]
fn external_link_confirmation_card_cancels_by_button_and_escape_without_opening() {
    let mut state = State::demo_scene("empty");
    state.pending_external_link = Some("https://example.com/docs".to_owned());
    let mut rt = runtime(state, true);
    assert!(
        rt.find("external-link-confirm-card").is_some(),
        "the card must show the link before anything opens"
    );

    click(&mut rt, "external-link-cancel");
    assert!(rt.state.pending_external_link.is_none());
    assert!(
        rt.state.note.is_none(),
        "Cancel opens nothing and leaves no note"
    );

    // A fresh runtime so the view is built with the card open (Escape is wired while it is).
    let mut state = State::demo_scene("empty");
    state.pending_external_link = Some("https://example.com/docs".to_owned());
    let mut rt = runtime(state, true);
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.pending_external_link.is_none(),
        "Escape cancels the card"
    );
}

#[test]
fn no_external_link_card_without_a_pending_link() {
    let rt = runtime(State::demo_scene("empty"), true);
    assert!(rt.find("external-link-confirm-card").is_none());
}

#[test]
fn html_file_preview_switches_between_source_and_static_rendering() {
    // The demo file-preview scene opens one preview tab; make it an HTML file.
    let mut state = State::demo_scene("file-preview");
    let preview = state.files.previews.first_mut().expect("demo file preview");
    preview.relative_path = "page.html".to_owned();
    preview.display_path = "page.html".to_owned();
    preview.status = crate::state::FilePreviewStatus::Ready(hermes_protocol::WorkspaceFilePreview {
        language: "html".to_owned(),
        text: r#"<body style="margin:0"><div style="background:#ff0000;width:50px;height:30px"></div></body>"#.to_owned(),
        byte_size: 96,
        ..Default::default()
    });
    preview.html_view = Default::default();
    preview.html_render = Default::default();
    let mut rt = runtime(state, true);
    assert!(
        rt.find("file-preview-html-rendered").is_some(),
        "the toggle is shown for html"
    );
    assert!(
        rt.find("html-preview-rendered").is_none(),
        "source is the default"
    );

    click(&mut rt, "file-preview-html-rendered");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("html-preview-rendered").is_some(),
        "the rendered page replaces the source"
    );
    assert!(
        rt.find("html-preview-note").is_some(),
        "the static-preview note is shown"
    );

    click(&mut rt, "file-preview-html-source");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("html-preview-rendered").is_none());
}

#[test]
fn rollback_diff_copies_the_full_text_and_shows_more_lines_in_batches() {
    let mut raw = String::from(
        "diff --git a/big.txt b/big.txt\n--- a/big.txt\n+++ b/big.txt\n@@ -0,0 +1,1000 @@\n",
    );
    for index in 1..=1000 {
        raw.push_str(&format!("+line {index}\n"));
    }
    let mut state = State::demo_scene("rollback-diff");
    state.rollback_diff = Some(hermes_protocol::RollbackDiffResult {
        stat: "1 file changed".to_owned(),
        diff: raw.clone(),
        rendered: None,
    });
    let mut rt = runtime(state, true);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.frame(1.0 / 60.0);

    assert!(
        rt.find("rollback-diff-truncated").is_some(),
        "the cut notice stays visible"
    );
    assert!(rt.find("rollback-diff-line-319").is_some());
    assert!(
        rt.find("rollback-diff-line-320").is_none(),
        "first batch is 320 lines"
    );

    scroll_right_sidebar_to(&mut rt, "rollback-diff-show-more");
    click(&mut rt, "rollback-diff-show-more");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.rollback_diff_lines, 640);
    assert!(
        rt.find("rollback-diff-line-639").is_some(),
        "second batch is visible"
    );
    assert!(rt.find("rollback-diff-line-640").is_none());

    scroll_right_sidebar_to(&mut rt, "rollback-diff-copy");
    click(&mut rt, "rollback-diff-copy");
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some(raw.as_str()),
        "Copy diff copies the whole diff, not just the visible batch"
    );
}

#[test]
fn rollback_diff_files_show_counts_collapse_and_keep_their_row_keys_in_both_themes() {
    let raw = concat!(
        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,3 @@\n",
        " keep\n-old\n+new one\n+new two\n",
        "diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n",
        "-b old\n+b new\n",
    );
    for dark in [true, false] {
        let mut state = State::demo_scene("rollback-diff");
        state.appearance = Some(dark);
        state.rollback_diff = Some(hermes_protocol::RollbackDiffResult {
            stat: "2 files changed".to_owned(),
            diff: raw.to_owned(),
            rendered: None,
        });
        let mut rt = runtime(state, dark);
        rt.frame(1.0 / 60.0);

        assert!(rt.find("rollback-diff-file-0-header").is_some());
        assert_eq!(element_text(&rt, "rollback-diff-file-0-added"), "+2");
        assert_eq!(element_text(&rt, "rollback-diff-file-0-removed"), "-1");
        assert_eq!(element_text(&rt, "rollback-diff-file-1-added"), "+1");
        assert_eq!(element_text(&rt, "rollback-diff-file-1-removed"), "-1");
        assert!(
            rt.find("rollback-diff-line-4").is_some(),
            "file 0 rows are shown when expanded"
        );

        scroll_right_sidebar_to(&mut rt, "rollback-diff-file-0-header");
        click(&mut rt, "rollback-diff-file-0-header");
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("rollback-diff-line-4").is_none(),
            "collapsed file hides its rows"
        );
        assert!(
            rt.find("rollback-diff-line-8").is_some(),
            "the other file keeps its rows and keys"
        );
        assert_eq!(
            element_text(&rt, "rollback-diff-file-0-added"),
            "+2",
            "counts stay"
        );

        click(&mut rt, "rollback-diff-file-0-header");
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("rollback-diff-line-4").is_some(),
            "expanding restores the rows"
        );
    }
}

#[test]
fn history_ghost_stays_on_the_caret_line_of_a_scrolled_composer() {
    let mut state = State::demo_scene("autopredict-history");
    state.appearance = Some(true);
    let lines = (1..=12)
        .map(|index| format!("draft line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    state.draft = rune::TextEdit::new(format!("{lines}\nExplain the"));
    let mut rt = runtime(state, true);
    click(&mut rt, "composer");
    // The click lands mid-draft. Moving the caret with real keys to the end scrolls the field to
    // it, and the ghost needs the caret at the end.
    let end = rt.state.draft.text.len();
    rt.state.draft.anchor = end - 1;
    rt.state.draft.focus = end - 1;
    rt.frame(1.0 / 60.0);
    press_key(&mut rt, Key::Right, Mods::default());
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.composer_scroll_y.get() > 0.0,
        "the field reports that it scrolled"
    );
    assert!(
        rt.find("composer-history-ghost").is_some(),
        "the ghost is not hidden by scrolling"
    );
    // The ghost moves with the field's scroll: it sits at the field's top minus the offset.
    let rect_of = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.rect)
            .unwrap_or_else(|| panic!("element `{key}` was not found"))
    };
    let field_top = rect_of(&rt, "composer-field")[1];
    let ghost_top = rect_of(&rt, "composer-history-ghost")[1];
    let offset = rt.state.composer_scroll_y.get();
    assert!(
        (ghost_top - (field_top - offset)).abs() < 0.5,
        "ghost top {ghost_top} should be field top {field_top} minus scroll {offset}"
    );
}

#[test]
fn agent_text_code_spans_render_tool_rows_and_action_headers_without_backticks() {
    let mut state = State::demo_scene("empty");
    state.selected = Some("demo-rust".to_owned());
    state.runtime_session = Some("live-runtime".to_owned());
    state.handle_event(GatewayEvent::new(
        "tool.start",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"Run `make test`",
            "args":{}
        }),
    ));
    state.handle_event(GatewayEvent::new(
        "tool.complete",
        Some("live-runtime"),
        json!({
            "tool_id":"t1",
            "name":"Run `make test`",
            "result":{"stdout":"ok","exit_code":0},
            "is_error":false
        }),
    ));
    let mut rt = runtime(state, true);
    click(&mut rt, "tool-group-toggle-t1");
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    let rendered: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.text)
        .filter(|text| text.contains("make test"))
        .collect();
    assert!(!rendered.is_empty(), "the tool row shows its title text");
    for text in &rendered {
        assert!(
            !text.contains('`'),
            "a literal backtick reached the screen: {text:?}"
        );
    }
}

#[test]
fn capabilities_required_rows_mark_gaps_and_show_with_an_empty_matrix() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Capabilities);
    state.operations_data = Some(serde_json::json!({
        "version": "0.9.1",
        "features": {"cron.list": true}
    }));
    let rt = runtime(state, true);
    assert!(rt.find("capabilities-required").is_some());
    assert!(
        rt.find("capabilities-required-0").is_some(),
        "required rows render next to the matrix"
    );
    let row_text = |index: usize| {
        rt.elements()
            .into_iter()
            .filter(|element| {
                element.key.as_deref() == Some(&format!("capabilities-required-{index}"))
            })
            .count()
    };
    assert!(row_text(0) >= 1);

    // With no matrix at all, the required list still shows and never hides the panel.
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Capabilities);
    state.operations_data = Some(serde_json::json!({"version": "0.9.1"}));
    let rt = runtime(state, true);
    assert!(rt.find("capabilities-features-empty").is_some());
    assert!(rt.find("capabilities-panel").is_some());
    assert!(rt.find("capabilities-required-0").is_some());
}

fn inbox_state(data: serde_json::Value) -> State {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Inbox);
    state.operations_data = Some(data);
    state
}

#[test]
fn operations_inbox_panel_renders_rows_preview_empty_loading_error_and_stale_states() {
    let data = serde_json::json!({
        "unread_count": 1,
        "items": [
            {"session_id": "sess-a", "job_name": "Morning brief", "delivered_at": 1766736000.0,
             "preview": "Plain <b>text</b> only", "unread": true, "running": false},
            {"session_id": "sess-b", "job_name": "Weekly report", "unread": false, "running": true}
        ]
    });
    let mut rt = runtime(inbox_state(data.clone()), true);
    assert!(rt.find("inbox-panel").is_some());
    assert!(rt.find("inbox-summary").is_some());
    assert!(rt.find("inbox-item-0").is_some());
    assert!(rt.find("inbox-item-1").is_some());
    assert!(
        rt.find("operations-content").is_none(),
        "no raw JSON for the Inbox"
    );
    assert!(rt.find("inbox-preview").is_none());

    scroll_right_sidebar_to(&mut rt, "inbox-item-0");
    click(&mut rt, "inbox-item-0");
    rt.frame(1.0 / 60.0);
    let preview = element_text(&rt, "inbox-preview");
    assert_eq!(
        preview, "Plain <b>text</b> only",
        "preview is shown as plain text"
    );

    // A selected item that a refresh dropped shows a stale note instead of a blank preview.
    let mut state = inbox_state(serde_json::json!({
        "items": [{"session_id": "sess-b", "job_name": "Weekly report"}]
    }));
    state.operations_inbox_selected = Some("sess-a".to_owned());
    let rt = runtime(state, true);
    assert!(rt.find("inbox-stale").is_some());
    assert!(rt.find("inbox-preview").is_none());

    // An empty list is explicit.
    let rt = runtime(inbox_state(serde_json::json!({"items": []})), true);
    assert!(rt.find("inbox-empty").is_some());

    // Loading and error states replace the panel.
    let mut state = inbox_state(data.clone());
    state.operations_loading = true;
    let rt = runtime(state, true);
    assert!(rt.find("operations-loading").is_some());
    assert!(rt.find("inbox-panel").is_none());

    let mut state = inbox_state(data);
    state.operations_error = Some("gateway busy".to_owned());
    let rt = runtime(state, true);
    assert!(rt.find("operations-error").is_some());
    assert!(rt.find("inbox-panel").is_none());
}

#[test]
fn operations_inbox_demo_fixture_is_redacted_and_renders_without_a_gateway() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Inbox);
    let rt = runtime(state, true);
    assert!(rt.find("inbox-panel").is_some());
    assert!(rt.find("inbox-item-1").is_some());
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown.iter().all(|text| !text.contains("demo-secret-inbox")),
        "secrets from the fixture never reach the screen"
    );
}

fn starmap_state(data: serde_json::Value) -> State {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Starmap);
    state.operations_data = Some(data);
    state
}

#[test]
fn operations_starmap_panel_renders_nodes_memory_detail_and_explicit_states() {
    let data = serde_json::json!({
        "nodes": [
            {"id": "a", "label": "Approval bridge", "kind": "skill", "category": "workflow",
             "useCount": 4, "state": "active", "pinned": true},
            {"id": "b", "label": "Retry policy", "kind": "skill", "category": "workflow"}
        ],
        "edges": [{"source": "a", "target": "b"}],
        "clusters": [{"category": "workflow", "count": 2}],
        "memory": [{"source": "profile", "title": "Preference", "body": "Short <b>summaries</b>."}]
    });
    let mut rt = runtime(starmap_state(data.clone()), true);
    assert!(rt.find("starmap-panel").is_some());
    assert!(rt.find("starmap-summary").is_some());
    assert!(rt.find("starmap-cluster-0").is_some());
    assert!(rt.find("starmap-node-0").is_some());
    assert!(rt.find("starmap-memory-0").is_some());
    assert!(
        rt.find("operations-content").is_none(),
        "no raw JSON for the starmap"
    );
    assert!(rt.find("starmap-truncated").is_none());

    scroll_right_sidebar_to(&mut rt, "starmap-node-0");
    click(&mut rt, "starmap-node-0");
    rt.frame(1.0 / 60.0);
    let detail = element_text(&rt, "starmap-detail");
    assert!(detail.contains("Uses: 4"), "{detail}");
    assert!(
        detail.contains("Linked to: Retry") || detail.contains("Linked to: b"),
        "{detail}"
    );

    scroll_right_sidebar_to(&mut rt, "starmap-memory-0");
    click(&mut rt, "starmap-memory-0");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        element_text(&rt, "starmap-body"),
        "Short <b>summaries</b>.",
        "memory body is plain text"
    );

    // A selection that no longer exists shows the stale note.
    let mut state = starmap_state(data);
    state.operations_starmap_selected = Some("node:gone".to_owned());
    let rt = runtime(state, true);
    assert!(rt.find("starmap-stale").is_some());

    // Empty map, truncation note, loading and error states.
    let rt = runtime(
        starmap_state(serde_json::json!({"nodes": [], "edges": []})),
        true,
    );
    assert!(rt.find("starmap-empty").is_some());

    let mut state = starmap_state(serde_json::json!({"nodes": [{"id": "x"}], "edges": []}));
    state.operations_loading = true;
    let rt = runtime(state, true);
    assert!(rt.find("operations-loading").is_some());
    assert!(rt.find("starmap-panel").is_none());

    let mut state = starmap_state(serde_json::json!({"nodes": [{"id": "x"}], "edges": []}));
    state.operations_error = Some("gateway busy".to_owned());
    let rt = runtime(state, true);
    assert!(rt.find("operations-error").is_some());
    assert!(rt.find("starmap-panel").is_none());
}

#[test]
fn operations_starmap_demo_fixture_is_redacted_and_renders_without_a_gateway() {
    let mut state = State::demo_scene("empty");
    state.settings_open = true;
    state.set_settings_section(crate::state::SettingsSection::Operations);
    state.select_operations_module(hermes_protocol::OperationalModule::Starmap);
    let rt = runtime(state, true);
    assert!(rt.find("starmap-panel").is_some());
    assert!(rt.find("starmap-node-2").is_some());
    let shown: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        shown
            .iter()
            .all(|text| !text.contains("demo-secret-starmap")),
        "fixture secrets never reach the screen"
    );
}

#[test]
fn operations_starmap_scene_opens_settings_operations_on_the_starmap_module() {
    let rt = runtime(State::demo_scene("operations-starmap"), true);
    assert!(
        rt.find("starmap-panel").is_some(),
        "the scene shows the Starmap panel"
    );
    assert!(
        rt.find("operations-content").is_none(),
        "no raw JSON for the Starmap module"
    );
}

#[test]
fn operations_inbox_scene_opens_settings_operations_on_the_inbox_module() {
    let rt = runtime(State::demo_scene("operations-inbox"), true);
    assert!(
        rt.find("inbox-panel").is_some(),
        "the scene shows the Inbox panel"
    );
    assert!(
        rt.find("operations-content").is_none(),
        "no raw JSON for the Inbox module"
    );
}

#[test]
fn project_selector_loading_shows_loading_then_an_error_with_retry_then_hides() {
    let mut state = State::demo_scene("empty");
    state.projects_tree_loading = true;
    let rt = runtime(state, true);
    assert!(
        rt.find("project-filter-loading").is_some(),
        "loading is visible"
    );
    assert!(rt.find("project-filter").is_none());

    let mut state = State::demo_scene("empty");
    state.projects_tree_error = Some("Could not load projects: connection reset".to_owned());
    let rt = runtime(state, true);
    assert!(
        rt.find("project-filter-error").is_some(),
        "the failure has a message"
    );
    assert!(
        rt.find("project-filter-retry").is_some(),
        "the failure can be retried"
    );
    assert!(rt.find("project-filter-hidden").is_none());

    let rt = runtime(State::demo_scene("empty"), true);
    assert!(
        rt.find("project-filter-hidden").is_some(),
        "no tree and no error stays hidden"
    );
    assert!(rt.find("project-filter-loading").is_none());
    assert!(rt.find("project-filter-error").is_none());
}

#[test]
fn project_selector_loading_scene_shows_the_loading_row() {
    let rt = runtime(State::demo_scene("project-selector-loading"), true);
    assert!(rt.find("project-filter-loading").is_some());
    assert!(rt.find("project-filter-hidden").is_none());
}

/// Id of the single terminal tab in a scene.
fn terminal_tab_id(state: &State) -> u64 {
    state
        .right_sidebar_tabs()
        .iter()
        .find_map(|tab| match tab {
            crate::state::RightSidebarTab::Terminal { id } => Some(*id),
            _ => None,
        })
        .expect("the scene opened a terminal tab")
}

#[test]
fn terminal_confirm_scene_offers_start_and_cancel_before_anything_runs() {
    let state = State::demo_scene("terminal-confirm");
    let id = terminal_tab_id(&state);
    assert_eq!(
        state.terminal.tab(id).expect("tab").phase(),
        &crate::terminal_tabs::TabPhase::Confirm
    );
    assert!(state.terminal.emulator(id).is_some());
    let rt = runtime(state, true);
    assert!(rt.find(&format!("terminal-confirm-{id}")).is_some());
    assert!(rt.find(&format!("terminal-confirm-start-{id}")).is_some());
    assert!(rt.find(&format!("terminal-confirm-cancel-{id}")).is_some());
    assert!(
        rt.find(&format!("terminal-screen-{id}")).is_none(),
        "no screen before the user starts the session"
    );
}

#[test]
fn terminal_open_scene_shows_the_live_screen_and_a_visible_cursor() {
    let state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let emulator = state.terminal.emulator(id).expect("emulator");
    let (_, cursor_y) = emulator.cursor();
    let runs = crate::terminal_panel::screen_runs(emulator, Some(emulator.cursor()));
    assert!(
        runs[cursor_y].iter().any(|run| run.attr.reverse),
        "the cursor cell is drawn reversed on its row"
    );
    let rt = runtime(state, true);
    assert!(rt.find(&format!("terminal-screen-{id}")).is_some());
    assert!(rt.find(&format!("terminal-stop-{id}")).is_some());
    assert!(rt.find(&format!("terminal-reconnect-{id}")).is_none());
}

#[test]
fn terminal_unavailable_scene_fails_without_a_caret_and_can_be_retried() {
    let state = State::demo_scene("terminal-unavailable");
    let id = terminal_tab_id(&state);
    assert!(matches!(
        state.terminal.tab(id).expect("tab").phase(),
        crate::terminal_tabs::TabPhase::Failed(_)
    ));
    let rt = runtime(state, true);
    assert!(rt.find(&format!("terminal-reconnect-{id}")).is_some());
    assert!(rt.find(&format!("terminal-stop-{id}")).is_none());
}

#[test]
fn terminal_stopped_scene_names_the_reason_and_offers_no_reconnect() {
    let state = State::demo_scene("terminal-stopped");
    let id = terminal_tab_id(&state);
    assert!(matches!(
        state.terminal.tab(id).expect("tab").phase(),
        crate::terminal_tabs::TabPhase::Stopped(crate::terminal_tabs::StopReason::Disabled)
    ));
    let rt = runtime(state, true);
    assert!(
        rt.find(&format!("terminal-reconnect-{id}")).is_none(),
        "a disabled gateway cannot be reconnected to"
    );
    assert!(rt.find(&format!("terminal-status-{id}")).is_some());
}

#[test]
fn terminal_ended_scene_reports_the_shell_exit() {
    let state = State::demo_scene("terminal-ended");
    let id = terminal_tab_id(&state);
    assert!(matches!(
        state.terminal.tab(id).expect("tab").phase(),
        crate::terminal_tabs::TabPhase::Closed(crate::terminal_tabs::TabEnd::ProcessExited)
    ));
    let rt = runtime(state, true);
    assert!(rt.find(&format!("terminal-status-{id}")).is_some());
    assert!(rt.find(&format!("terminal-stop-{id}")).is_none());
}

#[test]
fn terminal_screen_takes_keyboard_focus_on_press_and_the_composer_takes_it_back() {
    let state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let mut rt = runtime(state, true);
    let screen = format!("terminal-screen-{id}");
    assert_ne!(
        rt.presented_focus_key(),
        Some(screen.as_str()),
        "the screen does not take focus by itself"
    );
    click(&mut rt, &screen);
    assert_eq!(rt.presented_focus_key(), Some(screen.as_str()));
    click(&mut rt, "composer");
    assert_eq!(
        rt.presented_focus_key(),
        Some("composer"),
        "typing in the chat goes to the composer, not the shell"
    );
}

#[test]
fn terminal_copy_screen_puts_the_visible_text_on_the_clipboard() {
    let state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let mut rt = runtime(state, true);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    click(&mut rt, &format!("terminal-copy-{id}"));
    rt.frame(1.0 / 60.0);
    let copied = clipboard
        .text()
        .map(|text| text.to_string())
        .unwrap_or_default();
    assert!(copied.contains("demo@gateway"), "{copied:?}");
    assert!(copied.contains("error: nothing to do"), "{copied:?}");
}

#[test]
fn terminal_screen_and_status_have_accessible_labels() {
    let state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let rt = runtime(state, true);
    assert!(rt.find(&format!("terminal-screen-{id}")).is_some());
    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|element| element.label.as_deref() == Some("Terminal screen")),
        "the screen is announced as a terminal"
    );
}

#[test]
fn terminal_scrollback_is_in_the_scrollable_screen_above_the_live_rows() {
    let mut state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let generation = state.terminal.tab(id).expect("tab").generation();
    let output: String = (0..40).map(|n| format!("history {n}\r\n")).collect();
    state.terminal.event(
        id,
        generation,
        hermes_protocol::TerminalEvent::Output(hermes_protocol::TerminalBytes::new(
            output.into_bytes(),
        )),
        None,
    );
    let history = state
        .terminal
        .emulator(id)
        .expect("emulator")
        .scrollback()
        .len();
    assert!(history >= 16, "lines scrolled off: {history}");
    let rt = runtime(state, true);
    let oldest = format!("terminal-row-{id}-0");
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.key.as_deref() == Some(oldest.as_str())),
        "the oldest drawn row is in the screen's scroll content"
    );
    assert!(rt.find(&format!("terminal-screen-{id}")).is_some());
}

/// A terminal-open runtime whose tab has received `output` (fixture events, no session).
fn terminal_runtime_with_output(output: &str) -> (Runtime<State>, u64) {
    let mut state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let generation = state.terminal.tab(id).expect("tab").generation();
    state.terminal.event(
        id,
        generation,
        hermes_protocol::TerminalEvent::Output(hermes_protocol::TerminalBytes::new(
            output.as_bytes().to_vec(),
        )),
        None,
    );
    (runtime(state, true), id)
}

#[test]
fn terminal_wheel_scrolls_the_scrollback_unless_the_program_asked_for_mouse_reports() {
    let lines: String = (0..60).map(|n| format!("line {n}\r\n")).collect();

    // Without mouse mode the wheel scrolls the screen's scrollback.
    let (mut rt, id) = terminal_runtime_with_output(&lines);
    let key = format!("terminal-screen-{id}");
    let (x, y) = rt.find(&key).expect("screen");
    let bottom = rt.scroll_offset_f64(&key).expect("screen scroll offset").1;
    rt.wheel_event(rune::WheelEvent::new(0.0, 400.0).at(x, y));
    for _ in 0..30 {
        rt.frame(1.0 / 120.0);
    }
    let scrolled = rt.scroll_offset_f64(&key).expect("screen scroll offset").1;
    assert!(
        scrolled < bottom - 1.0,
        "wheel up should scroll back: bottom={bottom}, after={scrolled}"
    );

    // With mouse mode the wheel goes to the program and the scrollback stays put.
    let (mut rt, id) = terminal_runtime_with_output(&format!("\x1b[?1000h\x1b[?1006h{lines}"));
    let key = format!("terminal-screen-{id}");
    let (x, y) = rt.find(&key).expect("screen");
    let bottom = rt.scroll_offset_f64(&key).expect("screen scroll offset").1;
    rt.wheel_event(rune::WheelEvent::new(0.0, 400.0).at(x, y));
    for _ in 0..30 {
        rt.frame(1.0 / 120.0);
    }
    let after = rt.scroll_offset_f64(&key).expect("screen scroll offset").1;
    assert!(
        (after - bottom).abs() < 0.5,
        "mouse mode should keep the wheel for the program: bottom={bottom}, after={after}"
    );
}

#[test]
fn terminal_status_line_is_a_status_region_for_assistive_tech() {
    let state = State::demo_scene("terminal-open");
    let id = terminal_tab_id(&state);
    let rt = runtime(state, true);
    let status_key = format!("terminal-status-{id}");
    let elements = rt.elements();
    let status = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(status_key.as_str()))
        .expect("status line element");
    assert_eq!(status.role, "status", "the status line announces changes");
}
