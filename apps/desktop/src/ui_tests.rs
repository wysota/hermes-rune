//! Headless Rune interaction tests. They run the real layout and hit-testing path with no window.

use hermes_protocol::{Endpoint, GatewayEvent};
use rune::{Env, Runtime};
use serde_json::json;

use crate::state::State;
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
fn new_chat_clears_the_transcript_and_shows_the_welcome_state() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("welcome").is_none());
    click(&mut rt, "new-chat");
    assert!(rt.state.selected.is_none());
    assert!(rt.state.timeline.is_empty());
    assert!(rt.find("welcome").is_some());
}

#[test]
fn disconnected_scene_offers_retry_without_starting_network_from_a_demo_scene() {
    let mut rt = runtime(State::demo_scene("disconnected"), false);
    assert!(rt.find("error-banner").is_some());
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
fn sidebar_search_and_session_actions_are_wired() {
    let mut state = State::demo_scene("demo");
    state.session_search = rune::TextEdit::new("reconnect");
    let rt = runtime(state, true);
    assert!(rt.find("session-search").is_some());
    assert!(rt.find("session-row-0").is_some());
    assert!(rt.find("session-row-1").is_none());

    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("session-actions").is_none());
    assert!(rt.find("session-menu-button").is_some());
    click(&mut rt, "session-menu-button");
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
    click(&mut rt, "session-menu-button");
    click(&mut rt, "session-menu-delete");
    assert!(rt.find("session-delete-panel").is_some());
    assert!(rt.find("session-delete-confirm").is_some());
    assert!(rt.find("session-delete-cancel").is_some());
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
fn settings_popup_exposes_appearance_connection_and_privacy_controls() {
    let mut rt = runtime(State::demo_scene("demo"), true);
    assert!(rt.find("settings-button").is_some());
    assert!(rt.find("settings-popup").is_none());
    click(&mut rt, "settings-button");
    assert!(rt.find("settings-popup").is_some());
    for key in [
        "settings-theme-system",
        "settings-theme-light",
        "settings-theme-dark",
        "settings-refresh-profiles",
        "settings-clear-model",
        "settings-clear-media",
        "settings-reset-preferences",
    ] {
        assert!(rt.find(key).is_some(), "missing settings control `{key}`");
    }
    click(&mut rt, "settings-theme-light");
    assert_eq!(rt.state.appearance, Some(false));
    click(&mut rt, "settings-theme-system");
    assert_eq!(rt.state.appearance, None);
    click(&mut rt, "settings-button");
    assert!(!rt.state.settings_open);
    assert!(rt.find("settings-popup").is_none());
}

#[test]
fn load_more_button_appears_when_the_remote_reports_more_rows() {
    let mut state = State::demo_scene("demo");
    state.demo = false;
    state.sessions.truncate(1);
    state.sessions_total = 25;
    let rt = runtime(state, true);
    assert!(rt.find("load-more-sessions").is_some());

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
fn transcript_has_a_visible_scroll_bar_on_long_conversations() {
    let rt = runtime(State::demo_scene("demo"), true);
    let (x, _) = rt
        .find("scroll-bar")
        .expect("overflowing transcript mounts its scroll bar");
    assert!(
        x > 1200.0,
        "scroll bar should sit on the transcript's right edge, got x={x}"
    );
    assert!(
        rt.find("thumb").is_some(),
        "scroll bar thumb should be mounted"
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
fn tool_action_groups_collapse_and_expand_with_animation() {
    let state = State::demo_scene("demo");
    let tool_id = state
        .timeline
        .entries()
        .iter()
        .find(|entry| entry.role == hermes_protocol::EntryRole::Tool)
        .expect("demo timeline has a tool action")
        .id
        .clone();
    let toggle_key = format!("tool-group-toggle-{tool_id}");
    let group_state_key = format!("{}:{tool_id}", state.transcript_epoch());
    let mut rt = runtime(state, true);
    assert!(rt.find(&toggle_key).is_some());
    assert!(
        rt.find_by_role(
            "button",
            "Worked for 4m 41s, 1 action. Collapse agent actions"
        )
        .is_ok(),
        "group header should expose its duration and count"
    );
    assert!(rt.state.tool_group_expanded(&group_state_key));

    click(&mut rt, &toggle_key);
    assert!(!rt.state.tool_group_expanded(&group_state_key));
    assert!(rt.animating, "collapsing the group should animate");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find_by_role(
            "button",
            "Worked for 4m 41s, 1 action. Expand agent actions"
        )
        .is_ok()
    );

    click(&mut rt, &toggle_key);
    assert!(rt.state.tool_group_expanded(&group_state_key));
    assert!(rt.animating, "expanding the group should animate");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.find(&toggle_key).is_some());
}

#[test]
fn light_scene_uses_the_light_palette() {
    let rt = runtime(State::demo_scene("light"), false);
    assert_eq!(rt.state.appearance, Some(false));
    assert!(rt.find("composer").is_some());
}
