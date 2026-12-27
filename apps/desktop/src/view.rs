//! All Rune views for the Phase 0 Hermes client.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use hermes_protocol::{
    Entry, EntryNotice, EntryRole, EntryStatus, GroupApprovalChoice, GroupLogEvent,
    GroupMemberStatus, GroupPendingAction, GroupPendingActionKind, GroupRoomCycle, GroupRoomMember,
    ProfileRow, RollbackCheckpoint, SessionRow, ToolGroup,
};
use rune::{
    Align, Color, Cursor, Curve, Cx, Drag, Easing, El, FileDialogOptions, GridTrack, HasPopup,
    Icon, Link, LoopSpec, Phase as DragPhase, PointerPress, ScrollSpec, Side, Span, Spring,
    SurfaceFit, TextEdit, TextStyle, Transition, col, el, icon, memo, rich, row, text, text_input,
};
use rune_kit_core::{Kit, ScrollBar, ScrollBarStyle, Spinner, glyphs};

use crate::agent_avatar::{self, AGENT_MASKS, AVATAR_GRID, AgentMask};
use crate::agent_config::{self, FieldKind};
use crate::branding;
use crate::diff::{DiffLineKind, ParsedDiff, can_show_more_lines, parse_unified_diff_limited};
use crate::group_content::{
    GroupLinkBlockReason, classify_group_link, group_handle_ranges, rich_group_fence,
};

use crate::keybindings::KeybindingAction;
use crate::keycaps;
use crate::markdown::{
    Block, Inline, InlineLink, SyntaxClass, SyntaxSpan, TableAlign, highlight_code, parse_blocks,
    parse_blocks_streaming, parse_inline,
};
use crate::media::{self, MediaStatus};
use crate::palette::{PaletteCategory, PaletteEffect};
use crate::preferences::{ChatWidth, ToolActionPreview};
use crate::session_source::{SourceBadge, SourceGlyph};
use crate::state::{
    AttachmentKind, ComposerAttachment, RequiredFeatureStatus, required_feature_statuses,
};
use crate::state::{
    CompletionTrigger, DiagramViewer, ImageViewer, MIN_MAIN_CHAT_WIDTH, Phase, REASONING_EFFORTS,
    SignInState, State, clip, effort_label, effort_short_label, normalize_effort,
    profile_label_for, resolved_effort,
};
use crate::theme::{Palette, palette};

const BODY: TextStyle = TextStyle::new(14.0, 400.0).lh(21.5);
const BODY_STRONG: TextStyle = TextStyle::new(14.0, 600.0).lh(21.5);
const SMALL: TextStyle = TextStyle::new(12.0, 500.0).lh(17.0);
const SMALL_REGULAR: TextStyle = TextStyle::new(12.0, 400.0).lh(17.0);
const SMALL_STRONG: TextStyle = TextStyle::new(12.0, 600.0).lh(17.0);
const COMPACT_SESSION: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
const COMPACT_SESSION_STRONG: TextStyle = TextStyle::new(13.0, 600.0).lh(18.0);
const COMPACT_SESSION_TIME: TextStyle = TextStyle::new(11.0, 400.0).lh(15.0);
const THOUGHT: TextStyle = TextStyle::new(13.0, 400.0).lh(20.0);
const THOUGHT_STRONG: TextStyle = TextStyle::new(13.0, 600.0).lh(20.0);
const TITLE: TextStyle = TextStyle::new(15.5, 600.0).lh(21.0);
const BRAND: TextStyle = TextStyle::new(15.0, 700.0).lh(20.0);
const CODE: TextStyle = TextStyle::new(12.5, 400.0).lh(19.0).mono();
const CODE_LABEL: TextStyle = TextStyle::new(11.0, 600.0).lh(15.0).mono();
const PAGE_TITLE: TextStyle = TextStyle::new(23.0, 700.0).lh(30.0);
const DOWNLOAD_ICON: Icon = Icon {
    name: "hermes-download",
    view: 16.0,
    body: r#"<path d="M8 2.5V10.5M8 10.5L4.75 7.25M8 10.5L11.25 7.25M3 13.5H13" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const TERMINAL_ICON: Icon = Icon {
    name: "hermes-terminal",
    view: 16.0,
    body: r#"<path d="M3 4.5L7 8L3 11.5M8 11.5H13" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const LEFT_PANEL_ICON: Icon = Icon {
    name: "hermes-panel-left",
    view: 16.0,
    body: r#"<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" stroke="currentColor" stroke-width="1.4"/><path d="M5.75 3v10" stroke="currentColor" stroke-width="1.4"/>"#,
};
const RIGHT_PANEL_ICON: Icon = Icon {
    name: "hermes-panel-right",
    view: 16.0,
    body: r#"<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" stroke="currentColor" stroke-width="1.4"/><path d="M10.25 3v10" stroke="currentColor" stroke-width="1.4"/>"#,
};
const H1: TextStyle = TextStyle::new(20.0, 700.0).lh(27.0);
const H2: TextStyle = TextStyle::new(17.0, 650.0).lh(24.0);
const H3: TextStyle = TextStyle::new(15.0, 600.0).lh(21.5);
const BULLET: TextStyle = TextStyle::new(13.5, 600.0).lh(21.5);
const TABLE_TEXT: TextStyle = TextStyle::new(13.0, 400.0).lh(19.0);
const TABLE_HEADER: TextStyle = TextStyle::new(13.0, 650.0).lh(19.0);

pub fn view(state: &State, cx: &mut Cx<State>) -> El {
    cx.zoom(state.zoom);
    let (window_w, window_h) = cx.window_size();
    let reduced_motion = cx.is_reduced_motion();
    let dark = state.appearance.unwrap_or_else(|| cx.system_dark());
    let mut p = palette(dark);
    let [top, right, bottom, left] = cx.safe_area();
    let full_page_open = state.agents_open || state.settings_open || state.groups_open;
    // Keep the chat subtree mounted while a full-window page is open, so going back reuses its
    // memo/layout/text caches and scroll position instead of rebuilding a long transcript. The
    // opaque page covers the chat; inert/a11y_hidden keep it non-interactive and out of the
    // accessibility tree until Back.
    let mut app = row()
        .key("app")
        .w_full()
        .h_full()
        .fill(p.bg)
        .pt(top)
        .pr(right)
        .pb(bottom)
        .pl(left);
    if full_page_open {
        app = app.inert().a11y_hidden();
    }
    app = app
        .accepts_files(|_| true)
        .on_drop_hover(|s: &mut State, over, tx: &mut rune::Tx| {
            if s.drop_hover != over {
                s.drop_hover = over;
                tx.instant();
            }
        })
        .on_drop_files(|s: &mut State, files, tx: &mut rune::Tx| {
            s.drop_hover = false;
            s.handle_dropped_files(files);
            tx.instant();
        });
    let available_width = (window_w - left - right).max(0.0);
    let left_width = if state.left_sidebar_open() {
        state.sidebar_width()
    } else {
        0.0
    };
    let mut chat_width = (available_width - left_width).max(0.0);
    if state.right_sidebar_open() {
        let right_width = state.right_sidebar_width().min(chat_width);
        chat_width = (chat_width - right_width).max(0.0);
    }
    let content_limit = state.chat_width.max_width().unwrap_or(chat_width);
    p.max_diagram_width = (chat_width.min(content_limit) - 96.0).clamp(260.0, 1_560.0);
    // The composer frame: the chat column minus the 24 px padding on each side, capped like the
    // chat itself (HER-240).
    p.composer_width = (chat_width - 48.0).min(content_limit).max(0.0);
    let max_right_sidebar_width = (available_width - left_width - MIN_MAIN_CHAT_WIDTH).max(0.0);
    if state.left_sidebar_open() {
        app = app.child(sidebar_shell(state, &p, dark));
    }
    app = app.child(main(state, &p, dark, reduced_motion));
    if state.right_sidebar_open() {
        app = app.child(right_sidebar_shell(state, &p, max_right_sidebar_width));
    }
    // Keep one stable root around the app so opening or closing an overlay never remounts the
    // transcript viewport (which would drop its scroll position back to the bottom).
    let mut root = col()
        .key("app-root")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(app);
    if state.confirm_rollback.is_some()
        || state.confirm_control.is_some()
        || state.pending_branch_message.is_some()
        || state.pending_external_link.is_some()
        || state.screenshot_area_selecting
        || state.screenshot_menu_open
        || state.screenshot_busy
    {
        root = root.on_escape(|s: &mut State, tx: &mut rune::Tx| {
            if s.confirm_rollback.is_some()
                || s.confirm_control.is_some()
                || s.pending_branch_message.is_some()
                || s.pending_external_link.is_some()
            {
                s.dismiss_confirmations();
            } else if s.screenshot_area_selecting {
                s.cancel_screenshot_area_selection();
            } else if s.screenshot_menu_open {
                s.close_screenshot_menu();
            } else {
                s.cancel_screenshot();
            }
            tx.instant();
        });
    }
    if state.model_picker_open {
        root = root.child(model_picker(state, &p));
    }
    if state.model_options_open {
        root = root.child(model_options_popup(state, &p));
    }
    if state.screenshot_menu_open {
        root = root.child(screenshot_menu(state, &p));
    }
    if state.completion.open
        && let Some(popup) = completion_popover(state, &p)
    {
        root = root.child(popup);
    }
    if state.profile_picker_open {
        root = root.child(profile_picker(state, &p));
    }
    if state.session_menu_open {
        root = root.child(session_menu(state, &p));
    }
    if state.image_context_menu.is_some() {
        root = root.child(image_context_menu_popup(state, &p));
    }
    let main_has_header = !(state.phase == Phase::Connecting
        || state.loading_initial_chat
        || state.phase == Phase::Disconnected
        || (state.phase == Phase::SignInRequired && state.sign_in.is_some()));
    if !state.left_sidebar_open() && !main_has_header && !full_page_open {
        root = root.child(
            sidebar_toggle_button(
                "left-sidebar-toggle",
                "Show navigation sidebar",
                &LEFT_PANEL_ICON,
                false,
                &p,
                |s| s.toggle_left_sidebar(),
            )
            .absolute(16.0, 16.0),
        );
    }
    if let Some(viewer) = state.image_viewer.as_ref() {
        root = root.child(image_viewer_overlay(viewer, state, &p, window_w, window_h));
    }
    if let Some(viewer) = state.diagram_viewer.as_ref() {
        root = root.child(diagram_viewer_overlay(viewer, &p, window_w, window_h));
    }
    let mut full_page = el()
        .key("full-page-host")
        .mount_whole()
        .transition(Transition::none())
        .absolute(0.0, 0.0)
        .w_full()
        .h_full();
    if state.settings_open {
        full_page = full_page.child(
            settings_popup(state, &p)
                .pt(top)
                .pr(right)
                .pb(bottom)
                .pl(left),
        );
    } else if state.agents_open {
        full_page = full_page.child(
            agents_panel(state, &p)
                .pt(top)
                .pr(right)
                .pb(bottom)
                .pl(left),
        );
    } else if state.groups_open {
        full_page = full_page.child(
            groups_panel(state, &p)
                .pt(top)
                .pr(right)
                .pb(bottom)
                .pl(left),
        );
    }
    root = root.child(full_page);
    if state.group_create_dialog_open {
        root = root.child(group_create_dialog(state, &p));
    }
    if state.group_members_dialog.is_some() {
        root = root.child(group_members_dialog(state, &p));
    }
    if state.group_settings_dialog.is_some() {
        root = root.child(group_settings_dialog(state, &p));
    }
    if state.group_rename_dialog.is_some() {
        root = root.child(group_rename_dialog(state, &p));
    }
    if state.group_disband_dialog.is_some() {
        root = root.child(group_disband_dialog(state, &p));
    }
    if state.screenshot_area_selecting {
        root = root.child(screenshot_area_overlay(state, &p));
    }
    if state.command_palette_open {
        root = root.child(command_palette_overlay(state, &p));
    }
    root
}

pub(crate) fn apply_palette_effect(state: &mut State, effect: PaletteEffect, tx: &mut rune::Tx) {
    match effect {
        PaletteEffect::None => {}
        PaletteEffect::CopyText(text) => tx.copy(&text),
        PaletteEffect::Focus(key) => tx.focus(&key, true),
        PaletteEffect::ExportSelectedSession => {
            let options = FileDialogOptions {
                title: "Export transcript".into(),
                file_name: Some(state.suggested_export_filename()),
                confirm_label: Some("Export".into()),
                ..Default::default()
            };
            tx.save_file(options, move |s: &mut State, result, tx| match result {
                Ok(Some(path)) => {
                    s.export_session_to_path(&path);
                    tx.instant();
                }
                Ok(None) => {}
                Err(error) => {
                    s.error = Some(format!("Export dialog unavailable: {error}"));
                    tx.instant();
                }
            });
        }
    }
}

fn group_create_dialog(state: &State, p: &Palette) -> El {
    let busy = state.group_create_busy;
    let plan_error = state.group_create_plan_error();
    let validation_error = state.group_create_validation().err();
    let can_submit = state.can_submit_group_create();
    let profiles = state.filtered_group_create_profiles();
    let selected_count = state.group_create_selected.len();
    let mut content = col()
        .key("group-create-dialog")
        .role("dialog")
        .label("New group chat")
        .w(560.0)
        .max_w(560.0)
        .max_h(680.0)
        .gap(9.0)
        .padding(16.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            18.0,
            36.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text("New group chat".to_owned())
                        .key("group-create-title")
                        .font(H2)
                        .color(p.text),
                )
                .child(el().grow(1.0))
                .child(
                    text(format!("Profile · {}", state.profile_label()))
                        .key("group-create-route")
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        )
        .child(
            text("Uses the gateway's group driver (never a Desktop-driven chat). Bots on other computers are not supported yet: peer support is coming, so switch to the connection where those bots run to create a group chat there."
                .to_owned())
                .key("group-create-peer-note")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            text_input(
                &state.group_create_name,
                TextStyle::new(13.0, 400.0).lh(18.0),
            )
            .key("group-create-name")
            .label("Group name")
            .placeholder("Group name", p.text_faint)
            .single_line()
            .disabled(busy)
            .color(if busy { p.text_faint } else { p.text })
            .selection_color(p.selection)
            .w_full()
            .h(36.0)
            .px(10.0)
            .py(7.0)
            .radius(9.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft)
            .focus_border(p.accent)
            .on_edit(|s: &mut State| &mut s.group_create_name)
            .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
                s.group_create_input_changed();
                tx.instant();
            }),
        )
        .child(
            text_input(
                &state.group_create_search,
                TextStyle::new(12.5, 400.0).lh(18.0),
            )
            .key("group-create-search")
            .label("Search bots")
            .placeholder("Search bots…", p.text_faint)
            .single_line()
            .disabled(busy)
            .color(if busy { p.text_faint } else { p.text })
            .selection_color(p.selection)
            .w_full()
            .h(34.0)
            .px(10.0)
            .py(7.0)
            .radius(9.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft)
            .focus_border(p.accent)
            .on_edit(|s: &mut State| &mut s.group_create_search)
            .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
                s.group_create_input_changed();
                tx.instant();
            }),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(
                    text(format!("{selected_count} / 6 selected · choose 2–6 bots"))
                        .key("group-create-count")
                        .font(SMALL_STRONG)
                        .color(if !(2..=6).contains(&selected_count) {
                            p.text_muted
                        } else {
                            p.success
                        }),
                )
                .child(el().grow(1.0))
                .child(
                    text("Only bots on this connection".to_owned())
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        );
    let mut picker = col()
        .key("group-create-bot-list")
        .w_full()
        .gap(3.0)
        .max_h(220.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_bar_styled(avatar_scroll_bar(p));
    if profiles.is_empty() {
        picker = picker.child(
            text(if state.profiles.is_empty() {
                "No bots are available on this connection yet.".to_owned()
            } else {
                "No bots match this search.".to_owned()
            })
            .key("group-create-bot-empty")
            .w_full()
            .wrap()
            .px(8.0)
            .py(10.0)
            .font(SMALL)
            .color(p.text_faint),
        );
    } else {
        for profile in profiles {
            let name = profile.name.clone();
            let label = profile_label_for(profile);
            let selected = state.group_create_selected.iter().any(|item| item == &name);
            let mut row_el = row()
                .key(format!("group-create-bot-{name}"))
                .role("checkbox")
                .label(format!("Select bot {label}"))
                .checked(selected)
                .focusable(!busy)
                .press_on_return()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(8.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if selected {
                        p.border
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    el().size(22.0, 22.0)
                        .radius(6.0)
                        .fill(if selected { p.accent } else { p.panel_alt })
                        .border(1.0, if selected { p.accent } else { p.border_soft })
                        .center()
                        .child(
                            text(if selected {
                                "✓".to_owned()
                            } else {
                                String::new()
                            })
                            .font(SMALL_STRONG)
                            .color(p.accent_text),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(label)
                                .w_full()
                                .truncate()
                                .font(if selected { SMALL_STRONG } else { BODY })
                                .color(if busy { p.text_faint } else { p.text }),
                        )
                        .child(
                            text(profile.name.clone())
                                .w_full()
                                .truncate()
                                .font(SMALL)
                                .color(p.text_faint),
                        ),
                );
            if busy {
                row_el = row_el.disabled(true);
            } else {
                row_el = row_el.on_press(move |s: &mut State| {
                    s.toggle_group_create_profile(&name);
                });
            }
            picker = picker.child(row_el);
        }
    }
    content = content.child(picker).child(
        row().w_full().items_center().gap(6.0).child(
            text(format!("{} selected", selected_count))
                .key("group-create-selection-count")
                .font(SMALL)
                .color(p.text_muted),
        ),
    );
    if let Some(error) = &plan_error {
        content = content.child(
            col()
                .key("group-create-plan-error-card")
                .w_full()
                .gap(5.0)
                .px(10.0)
                .py(8.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(
                    text(error.clone())
                        .key("group-create-plan-error")
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                )
                .child(agent_action_button(
                    "group-create-retry",
                    "Retry",
                    !busy,
                    p,
                    |s| s.refresh_group_capabilities(),
                )),
        );
    } else if let Some(error) = &validation_error {
        content = content.child(
            text(error.clone())
                .key("group-create-validation")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(error) = &state.group_create_error {
        content = content.child(
            text(error.clone())
                .key("group-create-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(notice) = &state.group_create_notice {
        content = content.child(
            text(notice.clone())
                .key("group-create-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    if busy {
        content = content.child(
            text(state.group_create_busy_text.clone())
                .key("group-create-busy")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    let mut submit = row()
        .key("group-create-submit")
        .role("button")
        .label(if state.group_create_retrying() {
            "Retry create"
        } else {
            "Create group"
        })
        .focusable(can_submit)
        .press_on_return()
        .h(32.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .fill(if can_submit { p.accent } else { p.panel_alt })
        .border(1.0, if can_submit { p.accent } else { p.border_soft })
        .child(
            text(if state.group_create_retrying() {
                "Retry create".to_owned()
            } else {
                "Create group".to_owned()
            })
            .font(SMALL_STRONG)
            .color(if can_submit {
                p.accent_text
            } else {
                p.text_faint
            }),
        );
    if can_submit {
        submit = submit
            .hover_fill(p.accent)
            .on_press(|s: &mut State| s.submit_group_create());
    } else {
        submit = submit.disabled(true);
    }
    let mut cancel = mini_action_button("group-create-cancel", "Cancel", p);
    if busy {
        cancel = cancel.disabled(true);
    } else {
        cancel = cancel.on_press(|s: &mut State| s.close_group_create_dialog());
    }
    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(cancel)
            .child(submit),
    );
    let scrim = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.45,
    };
    col()
        .key("group-create-overlay")
        .role("dialog")
        .label("New group chat")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .pt(60.0)
        .focusable(true)
        .no_focus_ring()
        .modal(true, State::close_group_create_dialog)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_group_create_dialog())
        .focus_return("sidebar-groups-new")
        .child(
            el().key("group-create-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(scrim)
                .on_background_press(|s: &mut State, _tx: &mut rune::Tx| {
                    s.close_group_create_dialog();
                })
                .a11y_hidden(),
        )
        .child(content)
}

fn group_dialog_modal(
    key: &str,
    label: &str,
    backdrop_key: &str,
    focus_return: &str,
    close: fn(&mut State),
    _p: &Palette,
    content: El,
) -> El {
    let scrim = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.45,
    };
    col()
        .key(key)
        .role("dialog")
        .label(label)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .pt(60.0)
        .focusable(true)
        .no_focus_ring()
        .modal(true, close)
        .on_escape(move |s: &mut State, _tx: &mut rune::Tx| close(s))
        .focus_return(focus_return)
        .child(
            el().key(backdrop_key)
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(scrim)
                .on_background_press(move |s: &mut State, _tx: &mut rune::Tx| close(s))
                .a11y_hidden(),
        )
        .child(content)
}

fn group_room_choice_button(
    key: &str,
    label: &str,
    selected: bool,
    enabled: bool,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(enabled)
        .press_on_return()
        .h(28.0)
        .px(9.0)
        .center()
        .radius(7.0)
        .fill(if selected { p.accent_soft } else { p.panel_alt })
        .border(1.0, if selected { p.accent } else { p.border_soft })
        .child(text(label).font(SMALL_STRONG).color(if !enabled {
            p.text_faint
        } else if selected {
            p.accent
        } else {
            p.text_muted
        }));
    if enabled {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State| on_press(s));
    } else {
        button = button.disabled(true);
    }
    button
}

fn group_room_dialog_header(title: &str, subtitle: &str, title_key: &str, p: &Palette) -> El {
    col()
        .w_full()
        .gap(2.0)
        .child(text(title).key(title_key).font(H2).color(p.text))
        .child(
            text(subtitle.to_owned())
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
}

fn group_members_dialog(state: &State, p: &Palette) -> El {
    let Some(dialog) = state.group_members_dialog.as_ref() else {
        return el();
    };
    let busy = dialog.busy;
    let entries = state.group_members_picker();
    let room_name = state
        .selected_group_room_room()
        .map(|room| room.name)
        .unwrap_or_else(|| dialog.binding.room_id.clone());
    let peer_count = dialog
        .base_members
        .iter()
        .filter(|member| {
            member
                .target
                .as_ref()
                .and_then(|target| target.get("kind"))
                .and_then(Value::as_str)
                == Some("peer")
        })
        .count();
    let total = state.group_members_selected().len() + peer_count;
    let validation_error = state.group_members_validation().err();
    let can_submit = state.can_submit_group_members();
    let mut content = col()
        .key("group-members-dialog")
        .role("dialog")
        .label("Manage group members")
        .w(560.0)
        .max_w(560.0)
        .max_h(680.0)
        .gap(9.0)
        .padding(16.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .child(group_room_dialog_header(
            "Manage members",
            &format!("Room: {room_name}"),
            "group-members-title",
            p,
        ))
        .child(
            text_input(&dialog.search, TextStyle::new(12.5, 400.0).lh(18.0))
                .key("group-members-search")
                .label("Search bots")
                .placeholder("Search bots…", p.text_faint)
                .single_line()
                .disabled(busy)
                .color(if busy { p.text_faint } else { p.text })
                .selection_color(p.selection)
                .w_full()
                .h(34.0)
                .px(10.0)
                .py(7.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .focus_border(p.accent)
                .on_edit(|s: &mut State| {
                    &mut s
                        .group_members_dialog
                        .as_mut()
                        .expect("members dialog")
                        .search
                })
                .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
                    s.group_members_input_changed();
                    tx.instant();
                }),
        )
        .child(
            text(format!(
                "{total} / 6 selected · local seats can change; peer seats stay locked"
            ))
            .key("group-members-count")
            .font(SMALL_STRONG)
            .color(if (2..=6).contains(&total) {
                p.success
            } else {
                p.text_muted
            }),
        );
    let mut picker = col()
        .key("group-members-list")
        .w_full()
        .gap(3.0)
        .max_h(260.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_bar_styled(avatar_scroll_bar(p));
    if entries.is_empty() {
        picker = picker.child(
            text("No bots match this search.".to_owned())
                .key("group-members-empty")
                .w_full()
                .wrap()
                .px(8.0)
                .py(10.0)
                .font(SMALL)
                .color(p.text_faint),
        );
    } else {
        for entry in entries {
            let selected = entry.selected;
            let enabled = entry.local && !entry.locked && !entry.conflict && !busy;
            let key = if entry.local {
                format!("group-members-option-{}", entry.profile)
            } else {
                format!("group-members-peer-{}", entry.member_id)
            };
            let status_text = if !entry.local {
                "Remote bot — locked on its home gateway".to_owned()
            } else if entry.conflict {
                entry
                    .conflict_reason
                    .clone()
                    .unwrap_or_else(|| "Name conflict with an existing member".to_owned())
            } else if selected {
                "Selected".to_owned()
            } else {
                "Available".to_owned()
            };
            let mut option = row()
                .key(key)
                .role("checkbox")
                .label(format!("{} (@{})", entry.display_name, entry.handle))
                .checked(selected)
                .focusable(enabled)
                .press_on_return()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(8.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if selected {
                        p.border
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .child(
                    el().size(22.0, 22.0)
                        .radius(6.0)
                        .fill(if selected { p.accent } else { p.panel_alt })
                        .border(
                            1.0,
                            if entry.conflict || !entry.local {
                                p.border_soft
                            } else if selected {
                                p.accent
                            } else {
                                p.border_soft
                            },
                        )
                        .center()
                        .child(
                            text(if selected {
                                "✓".to_owned()
                            } else {
                                String::new()
                            })
                            .font(SMALL_STRONG)
                            .color(p.accent_text),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(entry.display_name.clone())
                                .w_full()
                                .truncate()
                                .font(if selected { SMALL_STRONG } else { BODY })
                                .color(if entry.conflict || !entry.local || busy {
                                    p.text_faint
                                } else {
                                    p.text
                                }),
                        )
                        .child(
                            text(format!("@{} · {status_text}", entry.handle))
                                .w_full()
                                .truncate()
                                .font(SMALL)
                                .color(if entry.conflict {
                                    p.warning
                                } else {
                                    p.text_faint
                                }),
                        ),
                );
            if enabled {
                let profile = entry.profile.clone();
                option = option
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.toggle_group_members_profile(&profile));
            } else {
                option = option.disabled(true);
            }
            picker = picker.child(option);
        }
    }
    content = content.child(picker);
    if let Some(error) = dialog.error.as_ref().or(validation_error.as_ref()) {
        content = content.child(
            text(error.clone())
                .key("group-members-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(notice) = dialog.notice.as_ref() {
        content = content.child(
            text(notice.clone())
                .key("group-members-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    if busy {
        content = content.child(
            text(dialog.busy_text.clone())
                .key("group-members-busy")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(agent_action_button(
                "group-members-cancel",
                "Cancel",
                !busy,
                p,
                |s| s.close_group_members_dialog(),
            ))
            .child(agent_action_button(
                "group-members-save",
                if busy { "Saving…" } else { "Save members" },
                can_submit,
                p,
                |s| s.submit_group_members(),
            )),
    );
    group_dialog_modal(
        "group-members-overlay",
        "Manage group members",
        "group-members-backdrop",
        "group-room-action-members",
        State::close_group_members_dialog,
        p,
        content,
    )
}

fn group_settings_dialog(state: &State, p: &Palette) -> El {
    let Some(dialog) = state.group_settings_dialog.as_ref() else {
        return el();
    };
    let busy = dialog.busy;
    let notes_bytes = state.group_settings_notes_bytes();
    let notes_over = notes_bytes > crate::state::GROUP_ROOM_NOTES_MAX_BYTES;
    let validation_error = state.group_settings_validation().err();
    let can_submit = state.can_submit_group_settings();
    let room_name = state
        .selected_group_room_room()
        .map(|room| room.name)
        .unwrap_or_else(|| dialog.binding.room_id.clone());
    let mut content = col()
        .key("group-settings-dialog")
        .role("dialog")
        .label("Room settings")
        .w(560.0)
        .max_w(560.0)
        .max_h(700.0)
        .gap(9.0)
        .padding(16.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .child(group_room_dialog_header(
            "Room settings",
            &format!("Room: {room_name}"),
            "group-settings-title",
            p,
        ))
        .child(
            col()
                .w_full()
                .gap(3.0)
                .child(text("Purpose").font(SMALL_STRONG).color(p.text_muted))
                .child(
                    text_input(&dialog.purpose, TextStyle::new(13.0, 400.0).lh(18.0))
                        .key("group-settings-purpose")
                        .label("Room purpose")
                        .placeholder("Room purpose (max 500 characters)", p.text_faint)
                        .single_line()
                        .max_len(crate::state::GROUP_ROOM_PURPOSE_MAX_CHARS)
                        .disabled(busy)
                        .color(if busy { p.text_faint } else { p.text })
                        .selection_color(p.selection)
                        .w_full()
                        .h(36.0)
                        .px(10.0)
                        .py(7.0)
                        .radius(9.0)
                        .fill(p.panel_alt)
                        .border(1.0, p.border_soft)
                        .focus_border(p.accent)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .group_settings_dialog
                                .as_mut()
                                .expect("settings dialog")
                                .purpose
                        })
                        .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
                            s.group_settings_input_changed();
                            tx.instant();
                        }),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(3.0)
                .child(text("Shared notes").font(SMALL_STRONG).color(p.text_muted))
                .child(
                    text_input(&dialog.notes, TextStyle::new(13.0, 400.0).lh(18.0))
                        .key("group-settings-notes")
                        .label("Shared notes")
                        .placeholder("Shared notes for the bots", p.text_faint)
                        .disabled(busy)
                        .color(if busy { p.text_faint } else { p.text })
                        .selection_color(p.selection)
                        .w_full()
                        .min_h(86.0)
                        .max_h(160.0)
                        .px(10.0)
                        .py(7.0)
                        .radius(9.0)
                        .fill(p.panel_alt)
                        .border(1.0, p.border_soft)
                        .focus_border(p.accent)
                        .on_edit(|s: &mut State| {
                            &mut s
                                .group_settings_dialog
                                .as_mut()
                                .expect("settings dialog")
                                .notes
                        })
                        .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
                            s.group_settings_input_changed();
                            tx.instant();
                        }),
                )
                .child(
                    text(format!(
                        "{notes_bytes} / {}",
                        crate::state::GROUP_ROOM_NOTES_MAX_BYTES
                    ))
                    .key("group-settings-notes-bytes")
                    .font(CODE_LABEL)
                    .color(if notes_over { p.danger } else { p.text_faint }),
                ),
        );
    let modes = state.group_settings_routing_modes();
    if !modes.is_empty() {
        let mut routing_row = row()
            .key("group-settings-routing")
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(6.0);
        for mode in modes {
            let Some(wire) = mode.as_wire() else {
                continue;
            };
            let label = match mode {
                hermes_protocol::GroupRouting::Everyone => "Everyone",
                hermes_protocol::GroupRouting::Lead => "Lead",
                hermes_protocol::GroupRouting::Auto => "Auto",
                hermes_protocol::GroupRouting::Unknown => continue,
            };
            let selected = state.group_settings_routing() == Some(mode);
            let key = format!("group-settings-routing-{wire}");
            routing_row = routing_row.child(group_room_choice_button(
                &key,
                label,
                selected,
                !busy,
                p,
                move |s| s.set_group_settings_routing(mode),
            ));
        }
        content = content.child(
            col()
                .w_full()
                .gap(4.0)
                .child(
                    text("Who answers first")
                        .font(SMALL_STRONG)
                        .color(p.text_muted),
                )
                .child(routing_row),
        );
        let members = state.group_room_current_members();
        if !members.is_empty() {
            let lead_id = state
                .group_settings_lead_member_id()
                .unwrap_or("")
                .to_owned();
            let mut lead_row = row()
                .key("group-settings-lead")
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(6.0);
            for member in &members {
                let id = member.member_id.clone();
                let label = group_room_member_name(member);
                let key = format!("group-settings-lead-{}", member.member_id);
                let selected = lead_id == member.member_id;
                lead_row = lead_row.child(group_room_choice_button(
                    &key,
                    &label,
                    selected,
                    !busy,
                    p,
                    move |s| s.set_group_settings_lead(&id),
                ));
            }
            content = content.child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(text("Room lead").font(SMALL_STRONG).color(p.text_muted))
                    .child(lead_row),
            );
        }
    }
    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(6.0)
            .child(text("Delivery target").font(SMALL).color(p.text_muted))
            .child(
                text(state.group_settings_delivery_target().unwrap_or_default())
                    .key("group-settings-target")
                    .font(CODE)
                    .color(p.text),
            ),
    );
    if let Some(error) = dialog.error.as_ref().or(validation_error.as_ref()) {
        content = content.child(
            text(error.clone())
                .key("group-settings-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if busy {
        content = content.child(
            text(dialog.busy_text.clone())
                .key("group-settings-busy")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(agent_action_button(
                "group-settings-cancel",
                "Cancel",
                !busy,
                p,
                |s| s.close_group_settings_dialog(),
            ))
            .child(agent_action_button(
                "group-settings-save",
                if busy { "Saving…" } else { "Save settings" },
                can_submit,
                p,
                |s| s.submit_group_settings(),
            )),
    );
    group_dialog_modal(
        "group-settings-overlay",
        "Room settings",
        "group-settings-backdrop",
        "group-room-action-settings",
        State::close_group_settings_dialog,
        p,
        content,
    )
}

fn group_rename_dialog(state: &State, p: &Palette) -> El {
    let Some(dialog) = state.group_rename_dialog.as_ref() else {
        return el();
    };
    let busy = dialog.busy;
    let validation_error = state.group_rename_validation().err();
    let can_submit = state.can_submit_group_rename();
    let room_id = dialog.binding.room_id.clone();
    let mut content = col()
        .key("group-rename-dialog")
        .role("dialog")
        .label("Rename group chat")
        .w(460.0)
        .max_w(460.0)
        .gap(9.0)
        .padding(16.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .child(group_room_dialog_header(
            "Rename group chat",
            &format!("Room id: {room_id}"),
            "group-rename-title",
            p,
        ))
        .child(
            text_input(&dialog.name, TextStyle::new(13.0, 400.0).lh(18.0))
                .key("group-rename-name")
                .label("Group name")
                .placeholder("Group name", p.text_faint)
                .single_line()
                .max_len(crate::state::GROUP_ROOM_NAME_MAX_CHARS)
                .disabled(busy)
                .color(if busy { p.text_faint } else { p.text })
                .selection_color(p.selection)
                .w_full()
                .h(36.0)
                .px(10.0)
                .py(7.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .focus_border(p.accent)
                .on_edit(|s: &mut State| {
                    &mut s.group_rename_dialog.as_mut().expect("rename dialog").name
                })
                .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
                    s.group_rename_input_changed();
                    tx.instant();
                }),
        );
    if let Some(error) = dialog.error.as_ref().or(validation_error.as_ref()) {
        content = content.child(
            text(error.clone())
                .key("group-rename-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(agent_action_button(
                "group-rename-cancel",
                "Cancel",
                !busy,
                p,
                |s| s.close_group_rename_dialog(),
            ))
            .child(agent_action_button(
                "group-rename-save",
                if busy { "Saving…" } else { "Save name" },
                can_submit,
                p,
                |s| s.submit_group_rename(),
            )),
    );
    group_dialog_modal(
        "group-rename-overlay",
        "Rename group chat",
        "group-rename-backdrop",
        "group-room-action-rename",
        State::close_group_rename_dialog,
        p,
        content,
    )
}

fn group_disband_dialog(state: &State, p: &Palette) -> El {
    let Some(dialog) = state.group_disband_dialog.as_ref() else {
        return el();
    };
    let busy = dialog.busy;
    let room_name = state
        .selected_group_room_room()
        .map(|room| room.name)
        .unwrap_or_else(|| dialog.binding.room_id.clone());
    let mut content = col()
        .key("group-disband-dialog")
        .role("dialog")
        .label("Disband group chat")
        .w(480.0)
        .max_w(480.0)
        .gap(9.0)
        .padding(16.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.danger)
        .child(group_room_dialog_header(
            "Disband group chat",
            &format!("Room: {room_name}"),
            "group-disband-title",
            p,
        ))
        .child(
            text("Disbanding permanently ends this group chat. It only closes after the gateway returns a matching disbanded tombstone; otherwise the room and its owner record stay available for another attempt."
                .to_owned())
                .key("group-disband-warning")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    if let Some(error) = dialog.error.as_ref() {
        content = content.child(
            text(error.clone())
                .key("group-disband-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if busy {
        content = content.child(
            text("Disbanding group chat…".to_owned())
                .key("group-disband-busy")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    content = content.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(el().grow(1.0))
            .child(agent_action_button(
                "group-disband-cancel",
                "Cancel",
                !busy,
                p,
                |s| s.close_group_disband_dialog(),
            ))
            .child(agent_action_button(
                "group-disband-confirm",
                if busy {
                    "Disbanding…"
                } else {
                    "Disband group chat"
                },
                !busy,
                p,
                |s| s.confirm_group_disband(),
            )),
    );
    group_dialog_modal(
        "group-disband-overlay",
        "Disband group chat",
        "group-disband-backdrop",
        "group-room-action-disband",
        State::close_group_disband_dialog,
        p,
        content,
    )
}

fn command_palette_overlay(state: &State, p: &Palette) -> El {
    let results = state.palette_matches();
    let count = results.len();
    let selected = state.palette_selected_index(count);
    let query = state.command_palette_query.text.clone();
    let selected_descendant = if count == 0 {
        None
    } else {
        Some(format!("palette-item-{selected}"))
    };
    let mut search = text_input(
        &state.command_palette_query,
        TextStyle::new(14.0, 400.0).lh(20.0),
    )
    .key("palette-search")
    .label("Search commands and sessions")
    .placeholder(
        "Type a command, session, profile or connection…",
        p.text_faint,
    )
    .role("combobox")
    .expanded(true)
    .controls("palette-results")
    .single_line()
    .autofocus()
    .color(p.text)
    .selection_color(p.selection)
    .grow(1.0)
    .min_w(0.0)
    .h(36.0)
    .px(10.0)
    .py(7.0)
    .radius(9.0)
    .fill(p.panel_alt)
    .border(1.0, p.border)
    .focus_border(p.accent)
    .on_edit(|s: &mut State| &mut s.command_palette_query)
    .on_input_change(|s: &mut State, tx: &mut rune::Tx| {
        s.command_palette_query_changed();
        tx.instant();
    })
    .on_input_key(
        |s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx| match &event.key {
            rune::Key::Escape => {
                s.close_command_palette();
                tx.instant();
                true
            }
            rune::Key::Up => {
                s.move_command_palette_selection(-1);
                tx.instant();
                true
            }
            rune::Key::Down => {
                s.move_command_palette_selection(1);
                tx.instant();
                true
            }
            rune::Key::Tab => {
                s.move_command_palette_selection(if event.mods.shift { -1 } else { 1 });
                tx.instant();
                true
            }
            rune::Key::Home => {
                s.command_palette_select_first();
                tx.instant();
                true
            }
            rune::Key::End => {
                s.command_palette_select_last();
                tx.instant();
                true
            }
            rune::Key::Enter => {
                let effect = s.activate_command_palette_selected();
                apply_palette_effect(s, effect, tx);
                tx.instant();
                true
            }
            _ => false,
        },
    );
    if let Some(descendant) = selected_descendant {
        search = search.active_descendant(descendant);
    }
    let mut list = col()
        .key("palette-results")
        .role("listbox")
        .label("Palette results")
        .w_full()
        .min_w(0.0)
        .gap(2.0);
    if count == 0 {
        list = list.child(
            text(if query.trim().is_empty() {
                "No commands are available in this context."
            } else {
                "No matching commands."
            })
            .key("palette-empty")
            .role("status")
            .w_full()
            .wrap()
            .px(10.0)
            .py(16.0)
            .font(BODY)
            .color(p.text_muted),
        );
    } else {
        let mut current_category: Option<PaletteCategory> = None;
        for (index, item) in results.iter().enumerate() {
            if current_category != Some(item.category) {
                current_category = Some(item.category);
                list = list.child(
                    text(item.category.title().to_uppercase())
                        .key(format!("palette-category-{}-{index}", item.category.id()))
                        .w_full()
                        .wrap()
                        .px(8.0)
                        .pt(8.0)
                        .pb(2.0)
                        .font(TextStyle::new(10.0, 700.0).lh(13.0))
                        .color(p.text_faint),
                );
            }
            let is_selected = index == selected;
            let is_enabled = item.enabled;
            let mut item_row = row()
                .key(format!("palette-item-{index}"))
                .role("option")
                .label(item.title.clone())
                .checked(is_selected)
                .aria_disabled(!is_enabled)
                .focusable(true)
                .press_on_return()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .fill(if is_selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if is_selected {
                        p.accent
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(item.title.clone())
                                .w_full()
                                .wrap()
                                .font(SMALL_STRONG)
                                .color(if is_enabled { p.text } else { p.text_faint }),
                        )
                        .child(
                            text(if !is_enabled {
                                item.disabled_reason
                                    .clone()
                                    .unwrap_or_else(|| "Unavailable.".to_owned())
                            } else if item.description.trim().is_empty() {
                                item.category.title().to_owned()
                            } else {
                                item.description.clone()
                            })
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(if !is_enabled {
                                p.danger
                            } else {
                                p.text_muted
                            }),
                        ),
                );
            if item.destructive {
                item_row = item_row.child(
                    text("destructive".to_owned())
                        .font(TextStyle::new(10.0, 600.0).lh(13.0))
                        .color(p.danger),
                );
            }
            if let Some(shortcut) = &item.shortcut {
                item_row = item_row.child(
                    keycaps::from_chord(
                        p,
                        shortcut,
                        if state.compact_keybindings {
                            keycaps::Size::Sm
                        } else {
                            keycaps::Size::Md
                        },
                        if is_selected {
                            keycaps::Tone::Selected
                        } else {
                            keycaps::Tone::Quiet
                        },
                        state.compact_keybindings,
                    )
                    .key(format!("palette-shortcut-{index}"))
                    .role("group")
                    .label(format!(
                        "Shortcut: {}",
                        keycaps::labels_for_chord(shortcut, state.compact_keybindings).join(" ")
                    )),
                );
            }
            let hover_index = index;
            item_row = item_row.on_hover(move |s: &mut State| {
                if s.command_palette_selected != hover_index {
                    s.set_command_palette_selection(hover_index);
                }
            });
            item_row = item_row.on_press(move |s: &mut State, tx: &mut rune::Tx| {
                let effect = s.activate_command_palette_index(index);
                apply_palette_effect(s, effect, tx);
                tx.instant();
            });
            list = list.child(item_row);
        }
    }
    let mut card = col()
        .key("command-palette-card")
        .w(680.0)
        .max_w(680.0)
        .gap(8.0)
        .padding(12.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            18.0,
            36.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text("Command palette".to_owned())
                        .font(SMALL_STRONG)
                        .color(p.text_muted),
                )
                .child(search),
        );
    if let Some(status) = &state.command_palette_status {
        card = card.child(
            text(status.clone())
                .key("palette-status")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    card = card
        .child(
            col()
                .key("palette-results-scroll")
                .w_full()
                .max_h(380.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .padding(2.0)
                .pr(14.0)
                .child(list)
                .scroll_bar_styled(
                    avatar_scroll_bar(p)
                        .track(Color::TRANSPARENT)
                        .track_hover(Color::TRANSPARENT),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .px(4.0)
                .child(
                    text(format!("{count} results"))
                        .key("palette-count")
                        .font(SMALL)
                        .color(p.text_faint),
                )
                .child(el().grow(1.0))
                .child(palette_shortcut_footer(state, p)),
        );
    let scrim = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.45,
    };
    col()
        .key("command-palette")
        .role("dialog")
        .label("Command palette")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .pt(72.0)
        .focusable(true)
        .no_focus_ring()
        .modal(true, State::close_command_palette)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_command_palette())
        .focus_return(state.command_palette_focus_return.clone())
        .child(
            el().key("command-palette-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(scrim)
                .on_background_press(|s: &mut State, _tx: &mut rune::Tx| {
                    s.close_command_palette();
                })
                .a11y_hidden(),
        )
        .child(card)
}

const SIDEBAR_HANDLE_WIDTH: f32 = 6.0;

fn sidebar_shell(state: &State, p: &Palette, dark: bool) -> El {
    row()
        .key("sidebar-shell")
        .w(state.sidebar_width())
        .h_full()
        .child(sidebar(state, p, dark).grow(1.0).min_w(0.0))
        .child(sidebar_resize_handle(p))
}

fn sidebar_resize_handle(p: &Palette) -> El {
    el().key("sidebar-resize-handle")
        .role("separator")
        .label("Resize sidebar")
        .w(SIDEBAR_HANDLE_WIDTH)
        .h_full()
        .hit()
        .cursor(Cursor::ResizeColumn)
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border_soft)
        .hover_fill(p.hover)
        .on_drag(
            |state: &mut State, drag: &mut Drag, tx: &mut rune::Tx| match drag.phase {
                DragPhase::Down => {
                    drag.data = state.sidebar_width();
                }
                DragPhase::Move => {
                    let zoom = if state.zoom.is_finite() && state.zoom > 0.0 {
                        state.zoom
                    } else {
                        1.0
                    };
                    if state.set_sidebar_width(drag.data + drag.dx / zoom) {
                        tx.instant();
                    }
                }
                _ => {}
            },
        )
}

const RIGHT_SIDEBAR_PADDING: f32 = 12.0;
const RIGHT_SIDEBAR_IMAGE_FRAME: f32 = 4.0;

fn right_sidebar_resize_handle(p: &Palette, effective_width: f32, max_width: f32) -> El {
    el().key("right-sidebar-resize-handle")
        .role("separator")
        .label("Resize right sidebar")
        .w(SIDEBAR_HANDLE_WIDTH)
        .h_full()
        .hit()
        .cursor(Cursor::ResizeColumn)
        .fill(p.sidebar)
        .border_sides([0.0, 0.0, 0.0, 1.0], p.border_soft)
        .hover_fill(p.hover)
        .on_drag(
            move |state: &mut State, drag: &mut Drag, tx: &mut rune::Tx| match drag.phase {
                DragPhase::Down => {
                    drag.data = effective_width;
                }
                DragPhase::Move => {
                    let zoom = if state.zoom.is_finite() && state.zoom > 0.0 {
                        state.zoom
                    } else {
                        1.0
                    };
                    // The handle sits on the sidebar's left edge: dragging left widens it.
                    // The main chat column minimum determines the upper bound at this moment.
                    let min_width = crate::state::RIGHT_SIDEBAR_MIN_WIDTH;
                    if max_width < min_width {
                        // Too narrow to resize within the main-chat minimum: overlay at the
                        // minimum width without overwriting the user's stored width.
                        return;
                    }
                    let requested = drag.data - drag.dx / zoom;
                    let target = requested.clamp(min_width, max_width);
                    if state.set_right_sidebar_width(target) {
                        tx.instant();
                    }
                }
                _ => {}
            },
        )
}

fn right_sidebar_shell(state: &State, p: &Palette, max_width: f32) -> El {
    let min_width = crate::state::RIGHT_SIDEBAR_MIN_WIDTH;
    let effective_width = if max_width < min_width {
        // Not enough room for left sidebar + minimum chat + minimum right sidebar: overlay the
        // right sidebar at its minimum width instead of collapsing it below usability.
        min_width
    } else {
        state.right_sidebar_width().clamp(min_width, max_width)
    };
    let header = row()
        .key("right-sidebar-header")
        .w_full()
        .h(48.0)
        .items_center()
        .gap(8.0)
        .px(14.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border_soft)
        .child(
            text("Sidebar")
                .grow(1.0)
                .font(SMALL_STRONG)
                .color(p.text_muted),
        )
        .child(
            row()
                .key("right-sidebar-open-files")
                .role("button")
                .label("Open project files")
                .focusable(true)
                .press_on_return()
                .items_center()
                .gap(4.0)
                .h(28.0)
                .px(8.0)
                .radius(7.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    icon(&glyphs::FOLDER, 13.0)
                        .color(p.text_muted)
                        .a11y_hidden(),
                )
                .child(text("Files").font(SMALL).color(p.text_muted))
                .on_press(|s: &mut State| s.open_files_tab()),
        )
        .child(
            row()
                .key("right-sidebar-open-artifacts")
                .role("button")
                .label("Open session artifacts")
                .focusable(true)
                .press_on_return()
                .items_center()
                .gap(4.0)
                .h(28.0)
                .px(8.0)
                .radius(7.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    icon(&glyphs::FILE_IMAGE, 13.0)
                        .color(p.text_muted)
                        .a11y_hidden(),
                )
                .child(text("Artifacts").font(SMALL).color(p.text_muted))
                .on_press(|s: &mut State| s.open_artifacts_tab()),
        )
        .child(
            row()
                .key("right-sidebar-open-terminal")
                .role("button")
                .label("Open host terminal")
                .focusable(true)
                .press_on_return()
                .items_center()
                .gap(4.0)
                .h(28.0)
                .px(8.0)
                .radius(7.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    icon(&glyphs::FILE_CODE, 13.0)
                        .color(p.text_muted)
                        .a11y_hidden(),
                )
                .child(text("Terminal").font(SMALL).color(p.text_muted))
                .on_press(|s: &mut State| s.open_terminal_tab()),
        )
        .child(
            row()
                .key("right-sidebar-close")
                .role("button")
                .label("Close right sidebar")
                .focusable(true)
                .press_on_return()
                .size(28.0, 28.0)
                .center()
                .radius(7.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(icon(&glyphs::CLOSE, 13.0).color(p.text_muted).a11y_hidden())
                .on_press(|s: &mut State| s.close_right_sidebar()),
        );

    let mut tabs = row()
        .key("right-sidebar-tabs")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .px(10.0)
        .py(8.0);
    for (index, tab) in state.right_sidebar_tabs().iter().enumerate() {
        tabs = tabs.child(right_sidebar_tab_chip(state, index, tab, p));
    }

    let active = state.right_sidebar_active();
    let content = match state.right_sidebar_tabs().get(active) {
        Some(crate::state::RightSidebarTab::Agent) | None => right_sidebar_agent_view(state, p),
        Some(crate::state::RightSidebarTab::Image {
            source, profile, ..
        }) => right_sidebar_image_view(state, active, source, profile, effective_width, p),
        Some(crate::state::RightSidebarTab::Diagram { source, .. }) => {
            right_sidebar_diagram_view(active, source, effective_width, p)
        }
        Some(crate::state::RightSidebarTab::Files { .. }) => right_sidebar_files_view(state, p),
        Some(crate::state::RightSidebarTab::FilePreview { id, name }) => {
            right_sidebar_file_preview_view(state, *id, name, p)
        }
        Some(crate::state::RightSidebarTab::Artifacts { .. }) => {
            right_sidebar_artifacts_view(state, effective_width, p)
        }
        Some(crate::state::RightSidebarTab::Terminal { id }) => {
            right_sidebar_terminal_view(state, *id, p)
        }
    };

    row()
        .key("right-sidebar-shell")
        .w(effective_width)
        .h_full()
        .fill(p.sidebar)
        .child(right_sidebar_resize_handle(p, effective_width, max_width))
        .child(
            col()
                .key("right-sidebar-pane")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .fill(p.sidebar)
                .child(header)
                .child(tabs)
                .child(
                    col()
                        .key("right-sidebar-content")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(content)
                        .scroll_bar_styled(avatar_scroll_bar(p)),
                ),
        )
}

fn right_sidebar_tab_chip(
    state: &State,
    index: usize,
    tab: &crate::state::RightSidebarTab,
    p: &Palette,
) -> El {
    let active = state.right_sidebar_active() == index;
    let (label, title, icon_ref, closable) = match tab {
        crate::state::RightSidebarTab::Agent => (
            "Agent".to_owned(),
            format!("Agent: {}", state.profile_label()),
            &glyphs::INFO,
            false,
        ),
        crate::state::RightSidebarTab::Image { source, .. } => {
            let name = media::display_name(&media::normalize_source(source));
            (
                clip(&name, 18),
                format!("Image {name}"),
                &glyphs::FILE_IMAGE,
                true,
            )
        }
        crate::state::RightSidebarTab::Diagram { .. } => (
            "Diagram".to_owned(),
            "Mermaid diagram".to_owned(),
            &glyphs::INFO,
            true,
        ),
        crate::state::RightSidebarTab::Files { .. } => (
            "Files".to_owned(),
            "Project files".to_owned(),
            &glyphs::FOLDER,
            true,
        ),
        crate::state::RightSidebarTab::FilePreview { name, .. } => (
            clip(name, 18),
            format!("File {name}"),
            &glyphs::FILE_CODE,
            true,
        ),
        crate::state::RightSidebarTab::Artifacts { .. } => (
            "Artifacts".to_owned(),
            "Session artifacts".to_owned(),
            &glyphs::FILE_IMAGE,
            true,
        ),
        crate::state::RightSidebarTab::Terminal { .. } => (
            "Terminal".to_owned(),
            "Host terminal".to_owned(),
            &glyphs::FILE_CODE,
            true,
        ),
    };
    let mut chip = row()
        .key(format!("right-sidebar-tab-chip-{index}"))
        .items_center()
        .gap(1.0)
        .h(28.0)
        .pl(8.0)
        .pr(if closable { 3.0 } else { 8.0 })
        .radius(8.0)
        .fill(if active { p.accent_soft } else { p.panel_alt })
        .border(1.0, if active { p.accent } else { p.border_soft })
        .child(
            row()
                .key(format!("right-sidebar-tab-{index}"))
                .role("button")
                .label(format!("Open tab {title}"))
                .focusable(true)
                .press_on_return()
                .items_center()
                .gap(5.0)
                .h_full()
                .child(
                    icon(icon_ref, 13.0)
                        .color(if active { p.accent } else { p.text_muted })
                        .a11y_hidden(),
                )
                .child(text(label).font(SMALL_STRONG).color(if active {
                    p.accent
                } else {
                    p.text_muted
                }))
                .on_press(move |s: &mut State| s.select_right_sidebar_tab(index)),
        );
    if closable {
        chip = chip.child(
            row()
                .key(format!("right-sidebar-tab-close-{index}"))
                .role("button")
                .label(format!("Close {title} tab"))
                .focusable(true)
                .press_on_return()
                .size(22.0, 22.0)
                .center()
                .radius(6.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(icon(&glyphs::CLOSE, 11.0).color(p.text_muted).a11y_hidden())
                .on_press(move |s: &mut State| {
                    s.close_right_sidebar_tab(index);
                }),
        );
    }
    chip
}

fn sidebar_agent_status(state: &State, p: &Palette) -> (Color, &'static str) {
    if state.busy {
        return (
            p.accent,
            if state.can_stop {
                "Streaming"
            } else {
                "Starting…"
            },
        );
    }
    match state.phase {
        Phase::Ready => (p.success, "Ready"),
        Phase::Connecting => (p.warning, "Connecting…"),
        Phase::SignInRequired => (p.warning, "Sign in required"),
        Phase::Disconnected => (p.danger, "Offline"),
    }
}

fn right_sidebar_files_view(state: &State, p: &Palette) -> El {
    let root = state.workspace_root_label();
    let current = state.files.current_path.trim_matches('/');
    let breadcrumb = if current.is_empty() {
        root.clone()
    } else {
        format!("{}/{}", root.trim_end_matches('/'), current)
    };
    let mut body = col()
        .key("right-sidebar-files")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .px(RIGHT_SIDEBAR_PADDING)
        .pt(14.0)
        .pb(24.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Project files".to_owned())
                                .font(SMALL_STRONG)
                                .color(p.text),
                        )
                        .child(
                            text(clip(&breadcrumb, 160))
                                .key("files-breadcrumb")
                                .w_full()
                                .truncate()
                                .font(CODE_LABEL)
                                .color(p.text_faint),
                        ),
                )
                .child(agent_action_button(
                    "files-up",
                    "Up",
                    !state.files.loading && !state.files.current_path.trim().is_empty(),
                    p,
                    |s| s.workspace_go_up(),
                ))
                .child(agent_action_button(
                    "files-refresh",
                    "Refresh",
                    !state.files.loading,
                    p,
                    |s| s.refresh_workspace_files(),
                )),
        );
    if state.files.loading {
        body = body.child(
            text("Loading folder…".to_owned())
                .key("files-loading")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    } else if let Some(error) = &state.files.error {
        body = body.child(
            text(error.clone())
                .key("files-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    } else if state.files.entries.is_empty() {
        body = body.child(
            text("This folder is empty.".to_owned())
                .key("files-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint),
        );
    } else {
        let mut list = col().key("files-list").w_full().gap(2.0);
        for (index, entry) in state.files.entries.iter().enumerate() {
            let name = entry.name.clone();
            let is_dir = entry.is_directory;
            let label = if is_dir {
                format!("Open folder {name}")
            } else {
                format!("File {name}")
            };
            let mut row_el = row()
                .key(format!("files-entry-{index}"))
                .role("button")
                .label(label)
                .focusable(true)
                .press_on_return()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(7.0)
                .px(8.0)
                .py(6.0)
                .radius(7.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(
                    icon(
                        if is_dir {
                            &glyphs::FOLDER
                        } else {
                            &glyphs::FILE
                        },
                        13.0,
                    )
                    .color(if is_dir { p.accent } else { p.text_faint })
                    .a11y_hidden(),
                )
                .child(
                    text(name.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL)
                        .color(p.text),
                );
            if is_dir {
                let folder = name.clone();
                row_el = row_el
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.open_workspace_child_dir(&folder));
            } else {
                let file = name.clone();
                row_el = row_el
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.open_workspace_file_preview(&file));
            }
            list = list.child(row_el);
        }
        body = body.child(list);
        if state.files.truncated {
            body = body.child(
                text(format!(
                    "Showing the first {} entries; open a subfolder to narrow the list.",
                    hermes_protocol::MAX_WORKSPACE_ENTRIES
                ))
                .key("files-truncated")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
            );
        }
    }
    body
}

const FILE_PREVIEW_MAX_LINES: usize = 1000;

fn format_file_preview_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn preview_copy_button(
    key: &str,
    label: &str,
    enabled: bool,
    p: &Palette,
    content: Option<String>,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .press_on_return()
        .h(30.0)
        .px(10.0)
        .center()
        .radius(8.0)
        .fill(if enabled { p.panel_alt } else { p.panel })
        .border(1.0, p.border_soft)
        .child(
            text(label)
                .font(SMALL_STRONG)
                .color(if enabled { p.text } else { p.text_faint }),
        );
    if enabled && let Some(content) = content {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(&content));
    } else {
        button = button.disabled(true);
    }
    button
}

fn file_preview_line_spans(spans: &[SyntaxSpan], start: usize, end: usize) -> Vec<SyntaxSpan> {
    spans
        .iter()
        .filter_map(|span| {
            let line_start = span.start.max(start);
            let line_end = span.end.min(end);
            if line_start < line_end {
                Some(SyntaxSpan {
                    start: line_start - start,
                    end: line_end - start,
                    class: span.class,
                })
            } else {
                None
            }
        })
        .collect()
}

fn file_preview_code_view(source: &str, language: &str, p: &Palette) -> El {
    let total_lines = source.lines().count();
    let rendered_source = if total_lines > FILE_PREVIEW_MAX_LINES {
        source
            .lines()
            .take(FILE_PREVIEW_MAX_LINES)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        source.lines().collect::<Vec<_>>().join("\n")
    };
    let lines: Vec<&str> = if total_lines == 0 {
        Vec::new()
    } else {
        rendered_source.split('\n').collect()
    };
    let syntax = highlight_code(language, &rendered_source);
    let mut rows = col()
        .key("file-preview-lines")
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .selection_group(true);
    let mut offset = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        let line = *line;
        let start = offset;
        let end = start + line.len();
        offset = end + 1;
        let line_spans = file_preview_line_spans(&syntax, start, end);
        let code_text = if line.is_empty() { " " } else { line };
        let mut code_el = if line_spans.is_empty() {
            text(code_text.to_owned())
        } else {
            rich(code_text.to_owned(), syntax_spans(&line_spans, p))
        };
        code_el = code_el
            .key(format!("file-preview-line-code-{number}"))
            .grow(1.0)
            .min_w(0.0)
            .wrap()
            .font(CODE)
            .color(p.text)
            .selectable(true)
            .selection_color(p.selection);
        rows = rows.child(
            row()
                .key(format!("file-preview-line-{number}"))
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(10.0)
                .child(
                    text(number.to_string())
                        .key(format!("file-preview-line-number-{number}"))
                        .w(36.0)
                        .font(CODE_LABEL)
                        .color(p.text_faint)
                        .align(Align::End),
                )
                .child(code_el),
        );
    }
    let mut container = col()
        .key("file-preview-code")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(10.0)
                .radius(10.0)
                .clip_rounded(10.0)
                .fill(p.code_bg)
                .border(1.0, p.border_soft)
                .child(rows),
        );
    if total_lines > FILE_PREVIEW_MAX_LINES {
        container = container.child(
            text(format!(
                "Showing the first {FILE_PREVIEW_MAX_LINES} of {total_lines} lines. Copy content copies all loaded text."
            ))
            .key("file-preview-line-limit")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.warning),
        );
    }
    container
}

fn right_sidebar_file_preview_view(state: &State, id: u64, name: &str, p: &Palette) -> El {
    let Some(preview) = state.file_preview_by_id(id) else {
        return col()
            .key("file-preview-missing")
            .w_full()
            .px(RIGHT_SIDEBAR_PADDING)
            .pt(14.0)
            .child(
                text("File preview is no longer available.".to_owned())
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            );
    };
    let display_path = preview.display_path.clone();
    let status = preview.status.clone();
    let meta = match &status {
        crate::state::FilePreviewStatus::Loading => "READ-ONLY · Loading…".to_owned(),
        crate::state::FilePreviewStatus::Error(_) => "READ-ONLY · Unavailable".to_owned(),
        crate::state::FilePreviewStatus::Ready(file) => {
            let language = if file.language.trim().is_empty() {
                "text".to_owned()
            } else {
                file.language.trim().to_ascii_uppercase()
            };
            let line_count = file.text.lines().count();
            let lines = if line_count == 0 {
                "no text lines".to_owned()
            } else {
                format!("{line_count} lines")
            };
            format!(
                "READ-ONLY · {language} · {} · {lines}",
                format_file_preview_bytes(file.byte_size)
            )
        }
    };
    let header = col()
        .w_full()
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(name.to_owned())
                .key("file-preview-title")
                .w_full()
                .truncate()
                .font(SMALL_STRONG)
                .color(p.text),
        )
        .child(
            text(clip(&display_path, 220))
                .key("file-preview-path")
                .w_full()
                .wrap()
                .font(CODE_LABEL)
                .color(p.text_faint),
        )
        .child(
            text(meta)
                .key("file-preview-meta")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_muted),
        );
    let copy_content = match &status {
        crate::state::FilePreviewStatus::Ready(file) if !file.binary && !file.text.is_empty() => {
            Some(file.text.clone())
        }
        _ => None,
    };
    let can_copy_content = copy_content.is_some();
    let mut actions = row()
        .key("file-preview-actions")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0);
    if matches!(status, crate::state::FilePreviewStatus::Error(_)) {
        actions = actions.child(agent_action_button(
            "file-preview-retry",
            "Retry",
            true,
            p,
            move |s| s.retry_file_preview(id),
        ));
    }
    if let Some((view, _)) = state.file_preview_html(id) {
        use crate::state::HtmlPreviewView;
        actions = actions
            .child(agent_action_button(
                "file-preview-html-source",
                "Source",
                view != HtmlPreviewView::Source,
                p,
                move |s| s.set_html_view(id, HtmlPreviewView::Source),
            ))
            .child(agent_action_button(
                "file-preview-html-rendered",
                "Rendered",
                view != HtmlPreviewView::Rendered,
                p,
                move |s| s.set_html_view(id, HtmlPreviewView::Rendered),
            ));
    }
    actions = actions
        .child(preview_copy_button(
            "file-preview-copy-content",
            "Copy content",
            can_copy_content,
            p,
            copy_content,
        ))
        .child(preview_copy_button(
            "file-preview-copy-path",
            "Copy path",
            true,
            p,
            Some(display_path),
        ))
        .child(agent_action_button(
            "file-preview-close",
            "Close",
            true,
            p,
            move |s| {
                s.close_file_preview(id);
            },
        ));
    let mut body = col()
        .key("right-sidebar-file-preview")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .px(RIGHT_SIDEBAR_PADDING)
        .pt(14.0)
        .pb(24.0)
        .child(header)
        .child(actions);
    match status {
        crate::state::FilePreviewStatus::Loading => {
            body = body.child(
                text("Loading file…".to_owned())
                    .key("file-preview-loading")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            );
        }
        crate::state::FilePreviewStatus::Error(error) => {
            body = body.child(
                text(error)
                    .key("file-preview-error")
                    .role("alert")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger),
            );
        }
        crate::state::FilePreviewStatus::Ready(file) => {
            if file.binary {
                let mime = if file.mime_type.trim().is_empty() {
                    String::new()
                } else {
                    format!(" · {}", file.mime_type.trim())
                };
                body = body.child(
                    text(format!(
                        "Binary file — preview is not available ({}{mime}).",
                        format_file_preview_bytes(file.byte_size)
                    ))
                    .key("file-preview-binary")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.warning),
                );
            } else {
                if file.truncated {
                    body = body.child(
                        text(format!(
                            "File is too large for a full preview; showing the first {} of {} bytes. Copy content copies only the loaded text.",
                            format_file_preview_bytes(file.text.len() as u64),
                            format_file_preview_bytes(file.byte_size)
                        ))
                        .key("file-preview-truncated")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.warning),
                    );
                }
                let html = state.file_preview_html(id);
                if let Some((crate::state::HtmlPreviewView::Rendered, render)) = html {
                    body = body.child(html_rendered_view(&render, p));
                } else if file.text.is_empty() {
                    body = body.child(
                        text("File is empty.".to_owned())
                            .key("file-preview-empty")
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_faint),
                    );
                } else {
                    body = body.child(file_preview_code_view(&file.text, &file.language, p));
                }
            }
        }
    }
    body
}

/// The static HTML rendering of a preview (HER-173). The note says what the render does not do.
fn html_rendered_view(render: &crate::state::HtmlRender, p: &Palette) -> El {
    use crate::state::HtmlRender;
    let note =
        text("Static preview: scripts do not run, and links and images are not loaded.".to_owned())
            .key("html-preview-note")
            .w_full()
            .wrap()
            .font(SMALL_REGULAR)
            .color(p.text_faint);
    let content = match render {
        HtmlRender::Ready(image) => el()
            .key("html-preview-rendered")
            .w_full()
            .h(480.0)
            .radius(8.0)
            .clip_rounded(8.0)
            .pixels_fit(image.pixels(), SurfaceFit::Fit)
            .role("img")
            .label("HTML page preview"),
        HtmlRender::Failed(error) => text(error.clone())
            .key("html-preview-error")
            .role("alert")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.danger),
        HtmlRender::Idle | HtmlRender::Rendering => text("Rendering preview…".to_owned())
            .key("html-preview-rendering")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted),
    };
    col()
        .key("html-preview")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(note)
        .child(content)
}

fn right_sidebar_agent_view(state: &State, p: &Palette) -> El {
    let name = state.profile_label();
    let (dot, status) = sidebar_agent_status(state, p);
    let description = state
        .profiles
        .iter()
        .find(|row| row.name == state.profile)
        .map(|row| row.description.trim())
        .filter(|description| !description.is_empty())
        .map(str::to_owned);
    let mut body = col()
        .key("right-sidebar-agent")
        .w_full()
        .items_center()
        .gap(10.0)
        .px(18.0)
        .pt(72.0)
        .pb(32.0)
        .child(
            agent_avatar_for_name(state, &state.profile, 112.0, p)
                .key("right-sidebar-agent-avatar"),
        )
        .child(
            text(name)
                .key("right-sidebar-agent-name")
                .w_full()
                .wrap()
                .align(Align::Center)
                .font(TextStyle::new(30.0, 700.0).lh(38.0))
                .color(p.text),
        )
        .child(
            row()
                .key("right-sidebar-agent-status")
                .items_center()
                .gap(7.0)
                .child(el().size(9.0, 9.0).radius(4.5).fill(dot))
                .child(
                    text(status)
                        .font(TextStyle::new(13.0, 500.0).lh(18.0))
                        .color(p.text_muted),
                ),
        );
    if let Some(description) = description {
        body = body.child(
            text(description)
                .key("right-sidebar-agent-description")
                .w_full()
                .wrap()
                .align(Align::Center)
                .font(TextStyle::new(13.0, 400.0).lh(19.0))
                .color(p.text_muted)
                .pt(6.0),
        );
    }
    body = body
        .child(right_sidebar_insights_section(state, p))
        .child(right_sidebar_usage_section(state, p))
        .child(right_sidebar_context_section(state, p))
        .child(right_sidebar_subagents_section(state, p))
        .child(right_sidebar_control_section(state, p))
        .child(right_sidebar_rollbacks_section(state, p));
    body
}

fn sidebar_section(key: &str, title: &str, p: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .gap(6.0)
        .pt(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(
            text(title.to_owned())
                .w_full()
                .font(SMALL_STRONG)
                .color(p.text_muted),
        )
}

fn sidebar_section_header(key: &str, title: &str, p: &Palette) -> El {
    row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            text(title.to_owned())
                .grow(1.0)
                .min_w(0.0)
                .font(SMALL_STRONG)
                .color(p.text_muted),
        )
        .key(key)
}

fn sidebar_card(key: impl Into<String>, p: &Palette) -> El {
    let key: String = key.into();
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
}

fn format_count(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if value < 0 { format!("-{out}") } else { out }
}

fn sidebar_status_color(status: Option<&str>, p: &Palette) -> Color {
    match status.unwrap_or("").to_ascii_lowercase().as_str() {
        "running" | "active" | "working" | "streaming" => p.accent,
        "paused" | "waiting" | "blocked" | "pending" | "deferred" => p.warning,
        "failed" | "error" | "stopped" | "interrupted" | "cancelled" => p.danger,
        "completed" | "done" | "success" | "idle" | "ready" => p.success,
        _ => p.text_muted,
    }
}

fn right_sidebar_insights_section(state: &State, p: &Palette) -> El {
    let header = sidebar_section_header("right-sidebar-insights-header", "Session", p).child(
        mini_action_button("right-sidebar-refresh-insights", "Refresh", p)
            .on_press(|s: &mut State| s.refresh_session_insights()),
    );
    let mut wrapper = col()
        .key("right-sidebar-insights")
        .w_full()
        .gap(6.0)
        .pt(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(header);
    if state.session_insights_loading {
        wrapper = wrapper.child(
            text("Loading session insights…")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_muted),
        );
    }
    if let Some(error) = state.session_insights_error.as_deref() {
        wrapper = wrapper.child(
            text(error.to_owned())
                .key("right-sidebar-insights-error")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.danger),
        );
    }
    wrapper
}

fn right_sidebar_usage_section(state: &State, p: &Palette) -> El {
    let mut section = sidebar_section("right-sidebar-usage", "Usage", p);
    let usage = state.session_usage.as_ref();
    let stats = state.session_stats.as_ref();
    if usage.is_none() && stats.is_none() {
        if !state.session_insights_loading {
            section = section.child(
                text("No usage data yet.")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_faint),
            );
        }
        return section;
    }
    let mut model_parts: Vec<String> = Vec::new();
    if let Some(usage) = usage {
        let model = usage.model.trim();
        if !model.is_empty() {
            model_parts.push(model.to_owned());
        }
    }
    if let Some(stats) = stats {
        let provider = stats.provider.trim();
        if !provider.is_empty() {
            if let Some(model) = model_parts.first_mut() {
                *model = format!("{provider} · {model}");
            } else {
                model_parts.push(provider.to_owned());
            }
        } else if model_parts.is_empty() && !stats.model.trim().is_empty() {
            model_parts.push(stats.model.trim().to_owned());
        }
    }
    if let Some(model) = model_parts.first() {
        section = section.child(
            text(model.clone())
                .key("right-sidebar-usage-model")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text),
        );
    }
    if let Some(usage) = usage {
        section = section.child(
            text(format!(
                "{} in · {} out · {} total · {} calls",
                format_count(usage.input),
                format_count(usage.output),
                format_count(usage.total),
                format_count(usage.calls)
            ))
            .key("right-sidebar-usage-tokens")
            .w_full()
            .wrap()
            .font(SMALL_REGULAR)
            .color(p.text_muted),
        );
        if let Some(used) = usage.context_used {
            let max = usage.context_max.unwrap_or(0);
            let percent = usage.context_percent.unwrap_or(0);
            section = section.child(
                text(format!(
                    "Context {} / {} ({}%)",
                    format_count(used),
                    format_count(max),
                    percent
                ))
                .key("right-sidebar-usage-context")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_muted),
            );
        }
        let mut extras: Vec<String> = Vec::new();
        if let Some(cost) = usage.cost_usd {
            extras.push(format!("${cost:.4}"));
        }
        if let Some(hit) = usage.cache_hit_pct {
            extras.push(format!("cache hit {hit}%"));
        }
        if let Some(latency) = usage.avg_latency_s {
            extras.push(format!("avg {latency:.2}s"));
        }
        if let Some(tps) = usage.avg_tps {
            extras.push(format!("{tps:.1} tok/s"));
        }
        if !extras.is_empty() {
            section = section.child(
                text(extras.join(" · "))
                    .key("right-sidebar-usage-cost")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_muted),
            );
        }
    }
    if let Some(stats) = stats {
        section = section.child(
            text(format!(
                "{} API calls · {} tokens",
                format_count(stats.api_calls),
                format_count(stats.total_tokens)
            ))
            .key("right-sidebar-usage-stats")
            .w_full()
            .wrap()
            .font(SMALL_REGULAR)
            .color(p.text_faint),
        );
    }
    section
}

fn right_sidebar_context_section(state: &State, p: &Palette) -> El {
    let mut section = sidebar_section("right-sidebar-context", "Context", p);
    let Some(context) = state.session_context.as_ref() else {
        return section.child(
            text("No context breakdown yet.")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_faint),
        );
    };
    section = section.child(
        text(format!(
            "{} / {} ({}%)",
            format_count(context.context_used),
            format_count(context.context_max),
            context.context_percent
        ))
        .key("right-sidebar-context-summary")
        .w_full()
        .wrap()
        .font(SMALL)
        .color(p.text),
    );
    let mut notes: Vec<String> = Vec::new();
    if !context.context_source.trim().is_empty() {
        notes.push(format!("source {}", context.context_source.trim()));
    }
    if context.context_estimated {
        notes.push("estimated".to_owned());
    }
    if !notes.is_empty() {
        section = section.child(
            text(notes.join(" · "))
                .key("right-sidebar-context-source")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_muted),
        );
    }
    for category in &context.categories {
        let dot = rune::hex(category.color.trim()).unwrap_or(p.accent);
        section = section.child(
            row()
                .key(format!("context-category-{}", category.id))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    text(if category.label.trim().is_empty() {
                        category.id.clone()
                    } else {
                        category.label.clone()
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_muted),
                )
                .child(
                    text(format_count(category.tokens))
                        .font(CODE_LABEL)
                        .color(p.text_faint),
                ),
        );
    }
    let loaded_files: Vec<_> = context
        .context_files
        .iter()
        .filter(|file| file.loaded)
        .collect();
    if !loaded_files.is_empty() {
        let mut files_col = col().key("right-sidebar-context-files").w_full().gap(2.0);
        for (index, file) in loaded_files.iter().take(4).enumerate() {
            let label = if file.label.trim().is_empty() {
                file.path.clone()
            } else {
                file.label.clone()
            };
            files_col = files_col.child(
                text(format!("{label} · ~{} tok", format_count(file.est_tokens)))
                    .key(format!("context-file-{index}"))
                    .w_full()
                    .wrap()
                    .font(CODE_LABEL)
                    .color(p.text_faint),
            );
        }
        section = section.child(files_col);
    }
    section
}

fn right_sidebar_subagents_section(state: &State, p: &Palette) -> El {
    let header = sidebar_section_header("right-sidebar-subagents-header", "Subagents", p).child(
        mini_action_button("right-sidebar-refresh-subagents", "Refresh", p)
            .on_press(|s: &mut State| s.refresh_subagents()),
    );
    let mut section = col()
        .key("right-sidebar-subagents")
        .w_full()
        .gap(6.0)
        .pt(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(header);
    if let Some(error) = state.subagent_error.as_deref() {
        section = section.child(
            text(error.to_owned())
                .key("right-sidebar-subagent-error")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.danger),
        );
    }
    match state.subagents.as_ref() {
        Some(list) if list.subagents.is_empty() && list.delegations.is_empty() => {
            section = section.child(
                text("No live subagents.")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_faint),
            );
        }
        Some(list) => {
            for subagent in &list.subagents {
                let id = subagent.subagent_id.clone();
                let goal = subagent
                    .goal
                    .as_deref()
                    .map(str::trim)
                    .filter(|goal| !goal.is_empty())
                    .unwrap_or("(untitled)");
                let status = subagent.status.as_deref().unwrap_or("live");
                let mut meta: Vec<String> = Vec::new();
                if let Some(model) = subagent.model.as_deref().filter(|m| !m.trim().is_empty()) {
                    meta.push(model.to_owned());
                }
                if let Some(count) = subagent.tool_count {
                    meta.push(format!("{count} tools"));
                }
                if let Some(tool) = subagent
                    .last_tool
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                {
                    meta.push(tool.to_owned());
                }
                let tail_id = id.clone();
                let interrupt_id = id.clone();
                let empty_steer = TextEdit::new("");
                let steer_draft = state.subagent_steer_draft(&id).unwrap_or(&empty_steer);
                let steer_edit_id = id.clone();
                let steer_button_id = id.clone();
                section = section.child(
                    sidebar_card(format!("subagent-row-{id}"), p)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .items_center()
                                .gap(6.0)
                                .child(
                                    text(goal.to_owned())
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .wrap()
                                        .font(SMALL_STRONG)
                                        .color(p.text),
                                )
                                .child(
                                    text(status.to_owned())
                                        .font(CODE_LABEL)
                                        .color(sidebar_status_color(subagent.status.as_deref(), p)),
                                ),
                        )
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap(4.0)
                                .child(
                                    text(if meta.is_empty() {
                                        id.clone()
                                    } else {
                                        meta.join(" · ")
                                    })
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .wrap()
                                    .font(CODE_LABEL)
                                    .color(p.text_faint),
                                )
                                .child(
                                    mini_action_button(&format!("subagent-tail-{id}"), "Tail", p)
                                        .on_press(move |s: &mut State| {
                                            s.load_subagent_tail(&tail_id)
                                        }),
                                )
                                .child(
                                    mini_action_button(
                                        &format!("subagent-interrupt-{id}"),
                                        "Interrupt",
                                        p,
                                    )
                                    .on_press(
                                        move |s: &mut State| s.interrupt_subagent(&interrupt_id),
                                    ),
                                ),
                        )
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(4.0)
                                .child(
                                    text_input(steer_draft, TextStyle::new(11.0, 400.0).lh(15.0))
                                        .key(format!("subagent-steer-input-{id}"))
                                        .label(format!("Steer message for {id}"))
                                        .placeholder("Steer this subagent…", p.text_faint)
                                        .color(p.text)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .min_h(28.0)
                                        .px(7.0)
                                        .py(4.0)
                                        .radius(7.0)
                                        .fill(p.panel)
                                        .border(1.0, p.border_soft)
                                        .on_edit(move |s: &mut State| {
                                            s.subagent_steer_draft_mut(&steer_edit_id)
                                        }),
                                )
                                .child(
                                    mini_action_button(&format!("subagent-steer-{id}"), "Steer", p)
                                        .on_press(move |s: &mut State| {
                                            s.submit_subagent_steer(&steer_button_id)
                                        }),
                                ),
                        ),
                );
            }
            for delegation in &list.delegations {
                let goal = delegation.goal.trim();
                let detail = delegation
                    .error
                    .as_deref()
                    .unwrap_or(status_text(&delegation.status));
                section = section.child(
                    text(format!(
                        "Delegation {} · {} · {}",
                        delegation.delegation_id,
                        if goal.is_empty() { "(untitled)" } else { goal },
                        detail.trim()
                    ))
                    .key(format!("subagent-delegation-{}", delegation.delegation_id))
                    .w_full()
                    .wrap()
                    .font(CODE_LABEL)
                    .color(p.warning),
                );
            }
        }
        None => {
            section = section.child(
                text("No live subagents.")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_faint),
            );
        }
    }
    if let Some(tail) = state.subagent_tail.as_ref() {
        if tail.available {
            let mut tail_view = col()
                .key("subagent-tail-view")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .px(8.0)
                .py(6.0)
                .radius(8.0)
                .fill(p.code_bg)
                .border(1.0, p.border_soft)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(format!("Tail · {}", tail.subagent_id))
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap()
                                .font(CODE_LABEL)
                                .color(p.text_muted),
                        )
                        .child(
                            text(if tail.truncated { "truncated" } else { "" })
                                .font(CODE_LABEL)
                                .color(p.warning),
                        ),
                );
            let tail_text = if tail.text.trim().is_empty() {
                "(empty transcript)".to_owned()
            } else {
                clip(&tail.text, 6000)
            };
            tail_view = tail_view.child(
                text(tail_text)
                    .key("subagent-tail-text")
                    .w_full()
                    .wrap()
                    .font(CODE)
                    .color(p.text)
                    .selectable(true),
            );
            section = section.child(tail_view);
        } else {
            section = section.child(
                text(format!("No live transcript for {} yet.", tail.subagent_id))
                    .key("subagent-tail-unavailable")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_faint),
            );
        }
    }
    section
}

fn status_text(status: &str) -> &str {
    let status = status.trim();
    if status.is_empty() { "failed" } else { status }
}

fn right_sidebar_control_section(state: &State, p: &Palette) -> El {
    let mut section = col()
        .key("right-sidebar-control")
        .w_full()
        .gap(6.0)
        .pt(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(
            sidebar_section_header("right-sidebar-control-header", "Control", p).child(
                mini_action_button("right-sidebar-refresh-control", "Refresh", p)
                    .on_press(|s: &mut State| s.refresh_session_control()),
            ),
        );
    if let Some(error) = state.session_control_error.as_deref() {
        section = section.child(
            text(error.to_owned())
                .key("right-sidebar-control-error")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.danger),
        );
    }
    let Some(control) = state.session_control.as_ref() else {
        return section.child(
            text("No session controls yet.")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_faint),
        );
    };
    let mut any = false;
    if let Some(goal) = control.goal.as_ref() {
        any = true;
        let title = if goal.title.trim().is_empty() {
            "Goal"
        } else {
            goal.title.trim()
        };
        let mut goal_card = sidebar_card("control-goal", p)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(title.to_owned())
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(goal.status.clone())
                            .font(CODE_LABEL)
                            .color(sidebar_status_color(Some(&goal.status), p)),
                    ),
            )
            .child(
                text(format!("{} / {} turns", goal.turns_used, goal.max_turns))
                    .w_full()
                    .wrap()
                    .font(CODE_LABEL)
                    .color(p.text_faint),
            );
        if !goal.subgoals.is_empty() {
            goal_card = goal_card.child(
                text(format!("Subgoals: {}", goal.subgoals.join(", ")))
                    .key("control-goal-subgoals")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_muted),
            );
        }
        if let Some(reason) = goal
            .paused_reason
            .as_deref()
            .filter(|r| !r.trim().is_empty())
        {
            goal_card = goal_card.child(
                text(format!("Paused: {reason}"))
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.warning),
            );
        }
        goal_card = goal_card.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(4.0)
                .child(
                    mini_action_button("control-goal-pause", "Pause", p)
                        .on_press(|s: &mut State| s.run_session_control_action("goal.pause", None)),
                )
                .child(
                    mini_action_button("control-goal-resume", "Resume", p).on_press(
                        |s: &mut State| s.run_session_control_action("goal.resume", None),
                    ),
                )
                .child(
                    mini_action_button("control-goal-clear", "Clear", p).on_press(
                        |s: &mut State| s.request_session_control_action("goal.clear", None),
                    ),
                ),
        );
        if state.confirm_control.as_deref() == Some("goal.clear") {
            goal_card = goal_card.child(control_confirm_card("goal.clear", p));
        }
        section = section.child(goal_card);
    }
    if let Some(loop_control) = control.loop_control.as_ref() {
        any = true;
        let mode = loop_control.mode.trim();
        let title = if mode.is_empty() {
            "Loop".to_owned()
        } else {
            format!("Loop · {mode}")
        };
        let mut loop_card = sidebar_card("control-loop", p)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(title)
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(loop_control.status.clone())
                            .font(CODE_LABEL)
                            .color(sidebar_status_color(Some(&loop_control.status), p)),
                    ),
            )
            .child(
                text(format!(
                    "{} ticks · every {}s",
                    loop_control.ticks_fired, loop_control.interval_seconds
                ))
                .w_full()
                .wrap()
                .font(CODE_LABEL)
                .color(p.text_faint),
            );
        if !loop_control.prompt.trim().is_empty() {
            loop_card = loop_card.child(
                text(clip(&loop_control.prompt, 120))
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_muted),
            );
        }
        loop_card = loop_card.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(4.0)
                .child(
                    mini_action_button("control-loop-pause", "Pause", p)
                        .on_press(|s: &mut State| s.run_session_control_action("loop.pause", None)),
                )
                .child(
                    mini_action_button("control-loop-resume", "Resume", p).on_press(
                        |s: &mut State| s.run_session_control_action("loop.resume", None),
                    ),
                )
                .child(
                    mini_action_button("control-loop-stop", "Stop", p).on_press(|s: &mut State| {
                        s.request_session_control_action("loop.stop", None)
                    }),
                ),
        );
        if state.confirm_control.as_deref() == Some("loop.stop") {
            loop_card = loop_card.child(control_confirm_card("loop.stop", p));
        }
        section = section.child(loop_card);
    }
    if let Some(heartbeat) = control.heartbeat.as_ref() {
        any = true;
        let mut heartbeat_card = sidebar_card("control-heartbeat", p)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(
                        text("Heartbeat".to_owned())
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(heartbeat.status.clone())
                            .font(CODE_LABEL)
                            .color(sidebar_status_color(Some(&heartbeat.status), p)),
                    ),
            )
            .child(
                text(format!(
                    "every {}s · fired {}×",
                    heartbeat.interval_seconds, heartbeat.fire_count
                ))
                .w_full()
                .wrap()
                .font(CODE_LABEL)
                .color(p.text_faint),
            );
        if !heartbeat.prompt.trim().is_empty() {
            heartbeat_card = heartbeat_card.child(
                text(clip(&heartbeat.prompt, 120))
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_muted),
            );
        }
        heartbeat_card = heartbeat_card.child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(4.0)
                .child(
                    mini_action_button("control-heartbeat-pause", "Pause", p).on_press(
                        |s: &mut State| s.run_session_control_action("heartbeat.pause", None),
                    ),
                )
                .child(
                    mini_action_button("control-heartbeat-resume", "Resume", p).on_press(
                        |s: &mut State| s.run_session_control_action("heartbeat.resume", None),
                    ),
                )
                .child(
                    mini_action_button("control-heartbeat-clear", "Clear", p).on_press(
                        |s: &mut State| s.request_session_control_action("heartbeat.clear", None),
                    ),
                ),
        );
        if state.confirm_control.as_deref() == Some("heartbeat.clear") {
            heartbeat_card = heartbeat_card.child(control_confirm_card("heartbeat.clear", p));
        }
        section = section.child(heartbeat_card);
    }
    if !any {
        section = section.child(
            text("No active controls.")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_faint),
        );
    }
    section
}

fn diff_status_card(key: &str, message: &str, color: Color, p: &Palette) -> El {
    col()
        .key(format!("{key}-card"))
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.code_bg)
        .border(1.0, p.border_soft)
        .child(
            text(message.to_owned())
                .key(key)
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(color),
        )
}

fn diff_files_view(
    key_prefix: &str,
    parsed: &ParsedDiff,
    collapsed: &BTreeSet<usize>,
    checkpoint: bool,
    p: &Palette,
) -> El {
    let mut files = col()
        .key(format!("{key_prefix}-files"))
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    if let Some(note) = parsed.truncation_note() {
        files = files.child(
            text(note)
                .key(format!("{key_prefix}-truncated"))
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.warning),
        );
    }
    let mut line_index = 0usize;
    for (file_index, file) in parsed.files.iter().enumerate() {
        let added = file
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .count();
        let removed = file
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Removed)
            .count();
        let expanded = !collapsed.contains(&file_index);
        let mut header = row()
            .key(format!("{key_prefix}-file-{file_index}-header"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(6.0)
            .px(8.0)
            .py(4.0)
            .fill(p.code_header);
        if checkpoint {
            header = header
                .role("button")
                .label(if expanded {
                    "Collapse file"
                } else {
                    "Expand file"
                })
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| s.toggle_rollback_diff_file(file_index))
                .child(
                    text(if expanded { "▾" } else { "▸" })
                        .key(format!("{key_prefix}-file-{file_index}-chevron"))
                        .font(CODE_LABEL)
                        .color(p.text_faint),
                );
        }
        header = header
            .child(text("FILE".to_owned()).font(CODE_LABEL).color(p.text_faint))
            .child(
                text(file.path.clone())
                    .key(format!("{key_prefix}-file-{file_index}-path"))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(CODE_LABEL)
                    .color(p.text),
            )
            .child(
                text(format!("+{added}"))
                    .key(format!("{key_prefix}-file-{file_index}-added"))
                    .font(CODE_LABEL)
                    .color(p.success),
            )
            .child(
                text(format!("-{removed}"))
                    .key(format!("{key_prefix}-file-{file_index}-removed"))
                    .font(CODE_LABEL)
                    .color(p.danger),
            );
        let mut card = col()
            .key(format!("{key_prefix}-file-{file_index}"))
            .w_full()
            .min_w(0.0)
            .gap(0.0)
            .radius(7.0)
            .clip_rounded(7.0)
            .fill(p.code_bg)
            .border(1.0, p.border_soft)
            .child(header);
        for line in &file.lines {
            // Collapsed files skip their rows, but keep counting so every row keeps its key.
            if !expanded {
                line_index += 1;
                continue;
            }
            let (fill, color) = match line.kind {
                DiffLineKind::FileHeader => (p.code_header, p.accent),
                DiffLineKind::HunkHeader => (p.panel_alt, p.syn_function),
                DiffLineKind::Added => (p.diff_add_bg, p.success),
                DiffLineKind::Removed => (p.diff_del_bg, p.danger),
                DiffLineKind::Context => (p.code_bg, p.text),
                DiffLineKind::Meta => (p.code_bg, p.text_faint),
            };
            card = card.child(
                text(line.text.clone())
                    .key(format!("{key_prefix}-line-{line_index}"))
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .selectable(true)
                    .selection_color(p.selection)
                    .px(8.0)
                    .py(1.0)
                    .fill(fill)
                    .font(CODE)
                    .color(color),
            );
            line_index += 1;
        }
        files = files.child(card);
    }
    files
}

#[allow(clippy::too_many_arguments)]
fn diff_panel(
    key_prefix: &str,
    title: &str,
    stat: &str,
    raw: &str,
    line_limit: usize,
    collapsed: &BTreeSet<usize>,
    checkpoint: bool,
    p: &Palette,
) -> El {
    let parsed = parse_unified_diff_limited(raw, line_limit);
    let summary = format!(
        "{} file{} · +{} -{}",
        parsed.files.len(),
        if parsed.files.len() == 1 { "" } else { "s" },
        parsed.added,
        parsed.removed
    );
    let mut panel = col()
        .key(format!("{key_prefix}-view"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.code_bg)
        .border(1.0, p.border_soft)
        .child(
            row()
                .key(format!("{key_prefix}-header"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(
                    text(title.to_owned())
                        .key(format!("{key_prefix}-title"))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(CODE_LABEL)
                        .color(p.text),
                )
                .child(
                    text(summary)
                        .key(format!("{key_prefix}-summary"))
                        .font(CODE_LABEL)
                        .color(p.text_muted),
                ),
        );
    if !stat.trim().is_empty() {
        panel = panel.child(
            text(clip(stat, 600))
                .key(format!("{key_prefix}-stat"))
                .w_full()
                .wrap()
                .selectable(true)
                .selection_color(p.selection)
                .font(CODE)
                .color(p.text_muted),
        );
    }
    let mut actions = row()
        .key(format!("{key_prefix}-actions"))
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .child(preview_copy_button(
            &format!("{key_prefix}-copy"),
            "Copy diff",
            !raw.trim().is_empty(),
            p,
            Some(raw.to_owned()),
        ));
    if checkpoint && can_show_more_lines(&parsed) {
        actions = actions.child(agent_action_button(
            &format!("{key_prefix}-show-more"),
            "Show more",
            true,
            p,
            |s| s.show_more_rollback_diff(),
        ));
    }
    panel = panel.child(actions);
    if parsed.is_empty() {
        panel.child(
            text("No textual diff lines.".to_owned())
                .key(format!("{key_prefix}-no-lines"))
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_faint),
        )
    } else {
        panel.child(diff_files_view(
            key_prefix, &parsed, collapsed, checkpoint, p,
        ))
    }
}

fn right_sidebar_rollbacks_section(state: &State, p: &Palette) -> El {
    let header = sidebar_section_header("right-sidebar-rollbacks-header", "Rollbacks", p)
        .child(
            mini_action_button("right-sidebar-session-diff", "Session diff", p)
                .on_press(|s: &mut State| s.refresh_rollback_session_diff()),
        )
        .child(
            mini_action_button("right-sidebar-refresh-rollbacks", "Refresh", p)
                .on_press(|s: &mut State| s.refresh_rollbacks()),
        );
    let mut section = col()
        .key("right-sidebar-rollbacks")
        .w_full()
        .gap(6.0)
        .pt(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(header)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(4.0)
                .child(
                    text_input(
                        &state.workspace_move_draft,
                        TextStyle::new(11.0, 400.0).lh(15.0),
                    )
                    .key("workspace-move-input")
                    .label("Session workspace directory")
                    .placeholder("Move workspace to…", p.text_faint)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(28.0)
                    .px(7.0)
                    .py(4.0)
                    .radius(7.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .on_edit(|s: &mut State| &mut s.workspace_move_draft),
                )
                .child(
                    mini_action_button("workspace-move-submit", "Move", p).on_press(
                        |s: &mut State| {
                            let cwd = s.workspace_move_draft.text.clone();
                            s.move_session_workspace(&cwd);
                        },
                    ),
                ),
        );
    if let Some(moved) = state.workspace_move.as_ref() {
        let detail = match moved.git_repo_root.as_deref() {
            Some(root) if !root.trim().is_empty() => {
                format!("Workspace: {} (repo {})", moved.cwd, root.trim())
            }
            _ => format!("Workspace: {}", moved.cwd),
        };
        section = section.child(
            text(detail)
                .key("workspace-move-result")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.text_muted),
        );
    }
    if let Some(error) = state.rollback_error.as_deref() {
        section = section.child(
            text(error.to_owned())
                .key("right-sidebar-rollback-error")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.danger),
        );
    }
    match state.rollbacks.as_ref() {
        Some(rollbacks) => {
            if !rollbacks.enabled {
                section = section.child(
                    text("Checkpoints are disabled for this workspace.")
                        .key("rollback-disabled")
                        .w_full()
                        .wrap()
                        .font(SMALL_REGULAR)
                        .color(p.text_muted),
                );
            }
            if rollbacks.checkpoints.is_empty() {
                section = section.child(
                    text("No checkpoints yet.")
                        .w_full()
                        .wrap()
                        .font(SMALL_REGULAR)
                        .color(p.text_faint),
                );
            }
            for checkpoint in &rollbacks.checkpoints {
                let hash = checkpoint.hash.clone();
                let diff_hash = hash.clone();
                let restore_checkpoint = checkpoint.clone();
                let message = checkpoint.message.trim();
                section = section.child(
                    sidebar_card(format!("rollback-row-{hash}"), p)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .items_center()
                                .gap(6.0)
                                .child(
                                    text(hash.clone())
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .wrap()
                                        .font(CODE_LABEL)
                                        .color(p.text),
                                )
                                .child(
                                    text(checkpoint.timestamp.clone())
                                        .font(CODE_LABEL)
                                        .color(p.text_faint),
                                ),
                        )
                        .child(
                            text(if message.is_empty() {
                                "(no message)".to_owned()
                            } else {
                                message.to_owned()
                            })
                            .w_full()
                            .wrap()
                            .font(SMALL_REGULAR)
                            .color(p.text_muted),
                        )
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap(4.0)
                                .child(
                                    mini_action_button(&format!("rollback-diff-{hash}"), "Diff", p)
                                        .on_press(move |s: &mut State| {
                                            s.preview_rollback_diff(&diff_hash)
                                        }),
                                )
                                .child(
                                    mini_action_button(
                                        &format!("rollback-restore-{hash}"),
                                        "Restore",
                                        p,
                                    )
                                    .on_press(
                                        move |s: &mut State| {
                                            s.request_rollback_restore(restore_checkpoint.clone())
                                        },
                                    ),
                                ),
                        ),
                );
                if state
                    .confirm_rollback
                    .as_ref()
                    .is_some_and(|pending| pending.hash == checkpoint.hash)
                {
                    section = section.child(rollback_confirm_card(checkpoint, p));
                }
            }
        }
        None => {
            section = section.child(
                text("No checkpoints loaded yet.")
                    .w_full()
                    .wrap()
                    .font(SMALL_REGULAR)
                    .color(p.text_faint),
            );
        }
    }
    if state.rollback_diff_loading {
        let hash = state.rollback_diff_hash.as_deref().unwrap_or("checkpoint");
        section = section.child(diff_status_card(
            "rollback-diff-loading",
            &format!("Loading checkpoint diff {}…", clip(hash, 16)),
            p.text_muted,
            p,
        ));
    } else if state.rollback_session_diff_loading {
        section = section.child(diff_status_card(
            "rollback-session-diff-loading",
            "Loading session workspace diff…",
            p.text_muted,
            p,
        ));
    }
    if let Some(diff) = state.rollback_diff.as_ref() {
        let raw = if !diff.diff.trim().is_empty() {
            diff.diff.as_str()
        } else {
            diff.rendered.as_deref().unwrap_or("")
        };
        if raw.trim().is_empty() {
            section = section.child(diff_status_card(
                "rollback-diff-empty",
                "No checkpoint changes.",
                p.text_faint,
                p,
            ));
        } else {
            let title = match state.rollback_diff_hash.as_deref() {
                Some(hash) if !hash.trim().is_empty() => {
                    format!("Checkpoint diff {}", clip(hash, 16))
                }
                _ => "Checkpoint diff".to_owned(),
            };
            section = section.child(diff_panel(
                "rollback-diff",
                &title,
                &diff.stat,
                raw,
                state.rollback_diff_lines,
                &state.rollback_diff_collapsed,
                true,
                p,
            ));
        }
    }
    if let Some(diff) = state.rollback_session_diff.as_ref() {
        if !diff.enabled {
            section = section.child(diff_status_card(
                "rollback-session-diff-unavailable",
                diff.error
                    .as_deref()
                    .filter(|error| !error.trim().is_empty())
                    .unwrap_or("Session diff unavailable: checkpoints are disabled."),
                p.text_muted,
                p,
            ));
        } else if let Some(error) = diff
            .error
            .as_deref()
            .filter(|error| !error.trim().is_empty())
        {
            section = section.child(diff_status_card(
                "rollback-session-diff-error",
                &format!("Session diff failed: {}", error.trim()),
                p.danger,
                p,
            ));
        } else if diff.empty || diff.diff.trim().is_empty() && diff.stat.trim().is_empty() {
            section = section.child(diff_status_card(
                "rollback-session-diff-empty",
                "No session workspace changes.",
                p.text_faint,
                p,
            ));
        } else {
            section = section.child(diff_panel(
                "rollback-session-diff",
                "Session diff",
                &diff.stat,
                &diff.diff,
                crate::diff::DIFF_MAX_RENDER_LINES,
                &BTreeSet::new(),
                false,
                p,
            ));
        }
    }
    if let Some(restore) = state.rollback_restore.as_ref() {
        let (message, color) = if restore.success {
            (
                format!(
                    "Restored to {}.",
                    restore.restored_to.as_deref().unwrap_or("checkpoint")
                ),
                p.success,
            )
        } else {
            let reason = restore
                .error
                .clone()
                .or_else(|| restore.reason.clone())
                .unwrap_or_else(|| "unknown reason".to_owned());
            (format!("Restore failed: {reason}"), p.danger)
        };
        section = section.child(
            text(message)
                .key("rollback-restore-result")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(color),
        );
    }
    section
}

fn rollback_confirm_card(checkpoint: &RollbackCheckpoint, p: &Palette) -> El {
    let short: String = checkpoint.hash.chars().take(7).collect();
    let message = checkpoint.message.trim();
    col()
        .key("rollback-confirm-card")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.danger_bg)
        .border(1.0, p.danger)
        .child(
            text(format!("Restore checkpoint {short}?"))
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.danger),
        )
        .child(
            text(format!(
                "{} · {}",
                checkpoint.timestamp.trim(),
                if message.is_empty() {
                    "(no message)"
                } else {
                    message
                }
            ))
            .w_full()
            .wrap()
            .font(CODE_LABEL)
            .color(p.text_muted),
        )
        .child(
            text("Restoring rewinds workspace files and may remove later chat history. This cannot be undone.")
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.danger),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(5.0)
                .child(
                    mini_action_button("rollback-confirm-restore", "Restore", p)
                        .on_press(|s: &mut State| s.confirm_rollback_restore()),
                )
                .child(
                    mini_action_button("rollback-confirm-cancel", "Cancel", p)
                        .on_press(|s: &mut State| s.cancel_rollback_restore()),
                ),
        )
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.cancel_rollback_restore())
}

/// Asks before an external link opens in the system browser (HER-173). The app has no embedded
/// browser: the page loads outside Hermes Rune, after this confirmation only.
fn external_link_confirm_card(target: &str, p: &Palette) -> El {
    col()
        .key("external-link-confirm-card")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border)
        .child(
            text("Open this link in your browser?".to_owned())
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.text),
        )
        .child(
            text(target.to_owned())
                .w_full()
                .wrap_anywhere()
                .font(SMALL_REGULAR)
                .color(p.text_muted),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(5.0)
                .child(
                    mini_action_button("external-link-open", "Open in browser", p).on_press(
                        |s: &mut State, tx: &mut rune::Tx| {
                            if let Some(target) = s.take_external_link() {
                                let reopened =
                                    tx.open_url_then(&target, |state: &mut State, result, tx| {
                                        if let Err(error) = result {
                                            state.error =
                                                Some(format!("Could not open link: {error}"));
                                            tx.instant();
                                        }
                                    });
                                if let Err(error) = reopened {
                                    s.error = Some(format!("Could not open link: {error}"));
                                }
                            }
                        },
                    ),
                )
                .child(
                    mini_action_button("external-link-cancel", "Cancel", p).on_press(
                        |s: &mut State| {
                            s.take_external_link();
                        },
                    ),
                ),
        )
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| {
            s.take_external_link();
        })
}

fn control_confirm_card(action: &str, p: &Palette) -> El {
    let (title, confirm_label, warning) = match action {
        "goal.clear" => (
            "Clear this goal?",
            "Clear goal",
            "Clearing removes the goal, its contract, subgoals and gates. This cannot be undone.",
        ),
        "loop.stop" => (
            "Stop this loop?",
            "Stop loop",
            "Stopping the loop cannot be undone from the client.",
        ),
        "heartbeat.clear" => (
            "Clear this heartbeat?",
            "Clear heartbeat",
            "Clearing the heartbeat cannot be undone from the client.",
        ),
        _ => (
            "Confirm this control action?",
            "Confirm",
            "This action cannot be undone from the client.",
        ),
    };
    col()
        .key("control-confirm-card")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.danger_bg)
        .border(1.0, p.danger)
        .child(
            text(title.to_owned())
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.danger),
        )
        .child(
            text(warning.to_owned())
                .w_full()
                .wrap()
                .font(SMALL_REGULAR)
                .color(p.danger),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(5.0)
                .child(
                    mini_action_button("control-confirm-yes", confirm_label, p)
                        .on_press(|s: &mut State| s.confirm_session_control_action()),
                )
                .child(
                    mini_action_button("control-confirm-no", "Cancel", p)
                        .on_press(|s: &mut State| s.cancel_session_control_action()),
                ),
        )
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.cancel_session_control_action())
}

fn right_sidebar_artifacts_view(state: &State, sidebar_width: f32, p: &Palette) -> El {
    let artifacts = state.session_artifacts();
    let mut body = col()
        .key("right-sidebar-artifacts")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .px(RIGHT_SIDEBAR_PADDING)
        .pt(14.0)
        .pb(24.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Session artifacts".to_owned())
                                .key("artifacts-title")
                                .font(SMALL_STRONG)
                                .color(p.text),
                        )
                        .child(
                            text(format!(
                                "{} artifact{} from this session",
                                artifacts.len(),
                                if artifacts.len() == 1 { "" } else { "s" }
                            ))
                            .key("artifacts-count")
                            .font(SMALL)
                            .color(p.text_muted),
                        ),
                )
                .child(agent_action_button(
                    "artifacts-refresh",
                    "Refresh",
                    true,
                    p,
                    |s| s.refresh_session_artifacts(),
                )),
        );
    if artifacts.is_empty() {
        return body.child(
            col()
                .key("artifacts-empty")
                .w_full()
                .gap(4.0)
                .px(10.0)
                .py(12.0)
                .radius(10.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(
                    text("No artifacts in this session yet.".to_owned())
                        .font(SMALL_STRONG)
                        .color(p.text_muted),
                )
                .child(
                    text("Images, files and attachments produced by replies and tool results appear here.".to_owned())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        );
    }
    let available_w =
        (sidebar_width - SIDEBAR_HANDLE_WIDTH - 2.0 * RIGHT_SIDEBAR_PADDING - 24.0).max(120.0);
    for artifact in artifacts {
        let id = artifact.id;
        let mut card = col()
            .key(format!("artifact-{id}"))
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .px(10.0)
            .py(10.0)
            .radius(10.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft);
        let kind_badge = match artifact.kind {
            crate::state::ArtifactKind::Image => "IMAGE",
            crate::state::ArtifactKind::File if artifact.binary => "BINARY FILE",
            crate::state::ArtifactKind::File => "FILE",
        };
        card = card.child(
            row().w_full().items_start().gap(8.0).child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(artifact.name.clone())
                            .key(format!("artifact-{id}-name"))
                            .w_full()
                            .wrap()
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(format!("{kind_badge} · {}", artifact.origin.label()))
                            .key(format!("artifact-{id}-meta"))
                            .w_full()
                            .wrap()
                            .font(CODE_LABEL)
                            .color(p.text_faint),
                    ),
            ),
        );
        match &artifact.status {
            crate::state::ArtifactStatus::ImageReady => {
                let found = state.media_entry_for_profile(&state.profile, &artifact.source);
                let image = match found.map(|entry| &entry.status) {
                    Some(MediaStatus::Ready(image)) => Some(image),
                    _ => None,
                };
                if let Some(image) = image {
                    let dims = image
                        .intrinsic_size()
                        .or_else(|| image.size().map(|[w, h]| [w as f32, h as f32]));
                    if let Some([width, height]) = dims.filter(|[w, h]| *w > 0.0 && *h > 0.0) {
                        let mut display_w = available_w;
                        let mut display_h = height * display_w / width;
                        if display_h > 190.0 {
                            display_h = 190.0;
                            display_w = width * display_h / height;
                        }
                        let open_source = artifact.source.clone();
                        let open_matched = format!("artifact-{id}-preview-zoom");
                        card = card.child(
                            col().w_full().items_center().child(
                                el().key(format!("artifact-{id}-preview"))
                                    .w(display_w)
                                    .h(display_h)
                                    .radius(8.0)
                                    .clip_rounded(8.0)
                                    .pixels_fit(image.pixels(), SurfaceFit::Fit)
                                    .role("button")
                                    .label(format!("Preview artifact {}", artifact.name))
                                    .focusable(true)
                                    .press_on_return()
                                    .cursor(Cursor::Pointer)
                                    .matched(open_matched.clone())
                                    .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                                        s.open_image_viewer(
                                            open_source.clone(),
                                            open_matched.clone(),
                                        );
                                    }),
                            ),
                        );
                    } else {
                        card = card.child(
                            text("Decoding image…".to_owned())
                                .key(format!("artifact-{id}-loading"))
                                .font(SMALL)
                                .color(p.text_muted),
                        );
                    }
                } else {
                    card = card.child(
                        text("Loading image preview…".to_owned())
                            .key(format!("artifact-{id}-loading"))
                            .font(SMALL)
                            .color(p.text_muted),
                    );
                }
            }
            crate::state::ArtifactStatus::ImageLoading => {
                card = card.child(
                    text("Loading image preview…".to_owned())
                        .key(format!("artifact-{id}-loading"))
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted),
                );
            }
            crate::state::ArtifactStatus::ImageError(message) => {
                card = card.child(
                    col()
                        .w_full()
                        .gap(5.0)
                        .child(
                            text(message.clone())
                                .key(format!("artifact-{id}-error"))
                                .role("alert")
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.danger),
                        )
                        .child(
                            mini_action_button(&format!("artifact-{id}-retry"), "Retry", p)
                                .on_press(move |s: &mut State| {
                                    s.retry_session_artifact(id);
                                }),
                        ),
                );
            }
            crate::state::ArtifactStatus::File => {
                card = card.child(
                    text(if artifact.binary {
                        "Binary artifact — preview disabled; download only.".to_owned()
                    } else {
                        "File artifact — preview disabled; download only.".to_owned()
                    })
                    .key(format!("artifact-{id}-file"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
                );
            }
            crate::state::ArtifactStatus::Rejected(reason) => {
                card = card.child(
                    text(format!("Unsupported artifact: {reason}"))
                        .key(format!("artifact-{id}-rejected"))
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                );
            }
        }
        let can_save = matches!(
            artifact.status,
            crate::state::ArtifactStatus::ImageReady | crate::state::ArtifactStatus::File
        );
        if can_save {
            let suggested = artifact.name.clone();
            card = card.child(
                row().w_full().justify_end().child(
                    row()
                        .key(format!("artifact-{id}-save"))
                        .role("button")
                        .label(format!("Save artifact {}", artifact.name))
                        .focusable(true)
                        .press_on_return()
                        .items_center()
                        .gap(5.0)
                        .h(28.0)
                        .px(9.0)
                        .radius(7.0)
                        .fill(p.panel)
                        .border(1.0, p.border_soft)
                        .hover_fill(p.hover)
                        .press_fill(p.selected)
                        .child(icon(&DOWNLOAD_ICON, 13.0).color(p.text_muted).a11y_hidden())
                        .child(text("Save").font(SMALL_STRONG).color(p.text))
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                            let options = FileDialogOptions {
                                title: "Save session artifact".into(),
                                file_name: Some(suggested.clone()),
                                confirm_label: Some("Save".into()),
                                ..Default::default()
                            };
                            tx.save_file(options, move |s: &mut State, result, tx| match result {
                                Ok(Some(path)) => {
                                    s.save_session_artifact(id, &path);
                                    tx.instant();
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    s.error = Some(format!("Save dialog unavailable: {error}"));
                                    tx.instant();
                                }
                            });
                        }),
                ),
            );
        }
        body = body.child(card);
    }
    body
}

fn right_sidebar_image_view(
    state: &State,
    index: usize,
    raw_source: &str,
    profile: &str,
    sidebar_width: f32,
    p: &Palette,
) -> El {
    let normalized = media::normalize_source(raw_source);
    let found = state
        .media_entry_for_profile(profile, raw_source)
        .or_else(|| state.media_entry_for_profile(profile, &normalized));
    let source = if found.is_some() {
        raw_source.to_owned()
    } else {
        normalized.clone()
    };
    let name = media::display_name(&source);
    let key = format!("right-sidebar-image-{index}");
    let matched = format!("{key}-img");
    let body = match found.map(|entry| &entry.status) {
        Some(MediaStatus::Ready(image)) => {
            let dims = image
                .intrinsic_size()
                .or_else(|| image.size().map(|[w, h]| [w as f32, h as f32]));
            match dims.filter(|[w, h]| *w > 0.0 && *h > 0.0) {
                Some([width, height]) => {
                    // Scale the image to fill the sidebar's inner width (including upscaling),
                    // keeping its intrinsic aspect ratio. The sidebar body scrolls vertically.
                    let available_w = (sidebar_width
                        - SIDEBAR_HANDLE_WIDTH
                        - 2.0 * RIGHT_SIDEBAR_PADDING
                        - 2.0 * RIGHT_SIDEBAR_IMAGE_FRAME)
                        .max(40.0);
                    let display_w = available_w;
                    let display_h = (height * display_w / width).max(1.0);
                    let open_source = source.clone();
                    let open_matched = matched.clone();
                    col()
                        .key(format!("{key}-frame"))
                        .items_center()
                        .gap(8.0)
                        .w_full()
                        .child(
                            col()
                                .padding(RIGHT_SIDEBAR_IMAGE_FRAME)
                                .radius(14.0)
                                .fill(p.panel_alt)
                                .border(1.0, p.border_soft)
                                .child(
                                    el().key(matched.clone())
                                        .w(display_w)
                                        .h(display_h)
                                        .radius(10.0)
                                        .clip_rounded(10.0)
                                        .pixels_fit(image.pixels(), SurfaceFit::Fit)
                                        .role("button")
                                        .label(format!("Open image {name} full size"))
                                        .focusable(true)
                                        .press_on_return()
                                        .cursor(Cursor::Pointer)
                                        .matched(matched.clone())
                                        .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                                            s.open_image_viewer(
                                                open_source.clone(),
                                                open_matched.clone(),
                                            );
                                        }),
                                ),
                        )
                        .child(
                            text(name.clone())
                                .w_full()
                                .wrap()
                                .align(Align::Center)
                                .font(SMALL_STRONG)
                                .color(p.text_muted)
                                .selectable(true)
                                .selection_color(p.selection),
                        )
                        .child(
                            text(format!(
                                "{} × {}",
                                width.round() as i64,
                                height.round() as i64
                            ))
                            .font(SMALL)
                            .color(p.text_faint)
                            .selectable(true)
                            .selection_color(p.selection),
                        )
                }
                None => media_placeholder(&key, &name, "Decoding image…", p, false),
            }
        }
        Some(MediaStatus::Loading) | None => {
            media_placeholder(&key, &name, "Loading image…", p, false)
        }
        Some(MediaStatus::Failed(error)) => media_placeholder(
            &key,
            &name,
            &format!("Could not load image: {error}"),
            p,
            true,
        ),
    };
    col()
        .key(&key)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(RIGHT_SIDEBAR_PADDING)
        .pt(18.0)
        .pb(24.0)
        .child(body)
}

fn right_sidebar_diagram_view(index: usize, source: &str, sidebar_width: f32, p: &Palette) -> El {
    let key = format!("right-sidebar-diagram-{index}");
    let matched = format!("{key}-card");
    let dark = p.text.luminance() > p.bg.luminance();
    let available_w = (sidebar_width
        - SIDEBAR_HANDLE_WIDTH
        - 2.0 * RIGHT_SIDEBAR_PADDING
        - 2.0 * RIGHT_SIDEBAR_IMAGE_FRAME)
        .max(160.0);
    let mut style = mermaid_style(dark, p);
    style.max_width = available_w;
    style.font = TextStyle::new(12.0, 400.0).lh(16.0);
    let open_source = source.to_owned();
    let open_matched = matched.clone();
    let menu_source = source.to_owned();
    let menu_matched = matched.clone();
    let content = match rune_mermaid::render(source, &style) {
        Some(diagram) => col()
            .key(matched.clone())
            .w_full()
            .min_w(0.0)
            .role("button")
            .label("Open Mermaid diagram full size")
            .focusable(true)
            .press_on_return()
            .cursor(Cursor::Pointer)
            .matched(matched.clone())
            .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                s.open_diagram_viewer(open_source.clone(), open_matched.clone());
            })
            .on_secondary_press(
                move |s: &mut State, _press: PointerPress, _tx: &mut rune::Tx| {
                    s.open_diagram_context_menu(menu_source.clone(), menu_matched.clone());
                },
            )
            .child(diagram),
        None => {
            let error = match rune_mermaid::try_render(source, &style) {
                Err(error) => error.to_string(),
                Ok(_) => "diagram is outside the supported Mermaid subset".to_owned(),
            };
            col()
                .key(key.clone())
                .w_full()
                .gap(6.0)
                .child(
                    text(format!("Could not render Mermaid diagram: {error}"))
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                )
                .child(code_block_view(
                    &format!("{key}-source"),
                    "mermaid",
                    source,
                    p,
                    false,
                ))
        }
    };
    col()
        .key(&key)
        .w_full()
        .items_center()
        .gap(8.0)
        .px(RIGHT_SIDEBAR_PADDING)
        .pt(18.0)
        .pb(24.0)
        .child(
            col()
                .w_full()
                .padding(RIGHT_SIDEBAR_IMAGE_FRAME)
                .radius(14.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(content),
        )
        .child(
            text("Mermaid diagram")
                .w_full()
                .wrap()
                .align(Align::Center)
                .font(SMALL_STRONG)
                .color(p.text_muted),
        )
        .child(
            text("Click to open full size · right-click for actions")
                .w_full()
                .wrap()
                .align(Align::Center)
                .font(SMALL)
                .color(p.text_faint),
        )
}

fn image_context_menu_popup(state: &State, p: &Palette) -> El {
    let Some(menu) = state.image_context_menu.as_ref() else {
        return el();
    };
    let matched = menu.matched.clone();
    let is_diagram = menu.diagram;
    let source = if is_diagram {
        menu.source.clone()
    } else {
        media::normalize_source(&menu.source)
    };
    let name = if is_diagram {
        "Mermaid diagram".to_owned()
    } else {
        media::display_name(&source)
    };
    let menu_row = |key: &str, label: &str| {
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .focusable(true)
            .press_on_return()
            .w_full()
            .items_center()
            .gap(8.0)
            .h(34.0)
            .px(10.0)
            .radius(7.0)
            .fill(Color::TRANSPARENT)
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .child(text(label.to_owned()).font(BODY).color(p.text))
    };
    let open_source = source.clone();
    let open_matched = matched.clone();
    let mut popup = col()
        .key(if is_diagram {
            "diagram-context-menu"
        } else {
            "image-context-menu"
        })
        .role("dialog")
        .label(if is_diagram {
            "Diagram actions".to_owned()
        } else {
            format!("Image actions for {name}")
        })
        .w(230.0)
        .padding(6.0)
        .gap(2.0)
        .radius(12.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            16.0,
            30.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .anchored(matched.clone(), Side::Bottom, Align::Start, 6.0)
        .modal(true, State::close_image_context_menu)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_image_context_menu())
        .focus_return(matched)
        .child(
            menu_row(
                if is_diagram {
                    "diagram-menu-show-sidebar"
                } else {
                    "image-menu-show-sidebar"
                },
                if is_diagram {
                    "Show diagram in sidebar"
                } else {
                    "Show in sidebar"
                },
            )
            .on_press(|s: &mut State| {
                s.show_context_image_in_sidebar();
            }),
        )
        .child(
            menu_row(
                if is_diagram {
                    "diagram-menu-open"
                } else {
                    "image-menu-open"
                },
                if is_diagram {
                    "Open diagram"
                } else {
                    "Open image"
                },
            )
            .on_press(move |s: &mut State| {
                s.close_image_context_menu();
                if is_diagram {
                    s.open_diagram_viewer(open_source.clone(), open_matched.clone());
                } else {
                    s.open_image_viewer(open_source.clone(), open_matched.clone());
                }
            }),
        );
    if !is_diagram {
        let download_source = source.clone();
        let download_name = name.clone();
        popup = popup.child(menu_row("image-menu-download", "Download image…").on_press(
            move |s: &mut State, tx: &mut rune::Tx| {
                let options = FileDialogOptions {
                    title: "Download image".into(),
                    file_name: Some(download_name.clone()),
                    confirm_label: Some("Save".into()),
                    ..Default::default()
                };
                let source_for_save = download_source.clone();
                s.close_image_context_menu();
                tx.save_file(options, move |s: &mut State, result, tx| match result {
                    Ok(Some(path)) => {
                        s.save_media_image(&source_for_save, &path);
                        tx.instant();
                    }
                    Ok(None) => {}
                    Err(error) => {
                        s.error = Some(format!("Download dialog unavailable: {error}"));
                        tx.instant();
                    }
                });
                tx.instant();
            },
        ));
    }
    popup
}

fn sidebar_groups_section(state: &State, p: &Palette) -> El {
    let Some(route) = state.active_group_capabilities_route() else {
        return col().key("sidebar-groups");
    };
    let status = state.group_capabilities_status();
    let mut section = col()
        .key("sidebar-groups")
        .w_full()
        .gap(4.0)
        .px(10.0)
        .pt(8.0)
        .pb(4.0);
    let mut header = row()
        .key("sidebar-groups-header")
        .w_full()
        .px(8.0)
        .items_center()
        .gap(6.0)
        .child(
            text("GROUP CHATS")
                .grow(1.0)
                .font(TextStyle::new(10.5, 700.0).lh(14.0))
                .color(p.text_faint),
        );
    if !matches!(status, crate::state::GroupCapabilitiesStatus::Checking) {
        let refresh_rooms = matches!(status, crate::state::GroupCapabilitiesStatus::Ready(_));
        header = header.child(
            mini_action_button("sidebar-groups-refresh", "Refresh", p).on_press(
                move |s: &mut State| {
                    if refresh_rooms {
                        s.refresh_group_rooms();
                    } else {
                        s.refresh_group_capabilities();
                    }
                },
            ),
        );
    }
    section = section.child(header);
    match status {
        crate::state::GroupCapabilitiesStatus::Checking => {
            section = section.child(
                text("Checking group chat support…".to_owned())
                    .key("sidebar-groups-checking")
                    .role("status")
                    .w_full()
                    .wrap()
                    .px(8.0)
                    .py(5.0)
                    .font(SMALL)
                    .color(p.text_muted),
            );
        }
        crate::state::GroupCapabilitiesStatus::Unavailable(failure) => {
            section = section.child(
                col()
                    .key("sidebar-groups-unavailable")
                    .w_full()
                    .gap(5.0)
                    .px(8.0)
                    .py(5.0)
                    .child(
                        text(failure.message().to_owned())
                            .key("sidebar-groups-error")
                            .role("alert")
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.danger),
                    )
                    .child(
                        mini_action_button("sidebar-groups-retry", "Retry", p)
                            .on_press(|s: &mut State| s.refresh_group_capabilities()),
                    ),
            );
        }
        crate::state::GroupCapabilitiesStatus::Ready(_) => {
            let room_state = state.active_group_rooms_state().unwrap_or_default();
            let new_row = row()
                .key("sidebar-groups-new")
                .role("button")
                .label("New group chat")
                .focusable(true)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(7.0)
                .px(8.0)
                .py(6.0)
                .radius(8.0)
                .fill(Color::TRANSPARENT)
                .border(1.0, Color::TRANSPARENT)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .on_press(|s: &mut State| s.request_new_group_chat())
                .child(text("+".to_owned()).font(SMALL_STRONG).color(p.accent))
                .child(text("New group chat".to_owned()).font(SMALL).color(p.text));
            section = section.child(new_row);
            if let Some(error) = &room_state.error {
                section = section.child(
                    col()
                        .key("sidebar-groups-error-banner")
                        .w_full()
                        .gap(4.0)
                        .px(8.0)
                        .py(4.0)
                        .child(
                            text(error.clone())
                                .key("sidebar-groups-error")
                                .role("alert")
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.danger),
                        )
                        .child(
                            mini_action_button("sidebar-groups-retry", "Retry", p)
                                .on_press(|s: &mut State| s.refresh_group_rooms()),
                        ),
                );
            }
            if room_state.loading && room_state.rooms.is_empty() {
                section = section.child(
                    text("Loading group chats…".to_owned())
                        .key("sidebar-groups-loading")
                        .role("status")
                        .w_full()
                        .wrap()
                        .px(8.0)
                        .py(6.0)
                        .font(SMALL)
                        .color(p.text_muted),
                );
            } else if room_state.rooms.is_empty() && room_state.loaded && room_state.error.is_none()
            {
                section = section.child(
                    text("No group chats yet.".to_owned())
                        .key("sidebar-groups-empty")
                        .w_full()
                        .wrap()
                        .px(8.0)
                        .py(6.0)
                        .font(SMALL)
                        .color(p.text_faint),
                );
            } else if room_state.rooms.is_empty() && room_state.error.is_none() {
                section = section.child(
                    text("Loading group chats…".to_owned())
                        .key("sidebar-groups-loading")
                        .role("status")
                        .w_full()
                        .wrap()
                        .px(8.0)
                        .py(6.0)
                        .font(SMALL)
                        .color(p.text_muted),
                );
            }
            for (index, room) in room_state.rooms.iter().enumerate() {
                let name = if room.name.trim().is_empty() {
                    room.room_id.clone()
                } else {
                    room.name.clone()
                };
                let selected = state.is_group_room_selected(&route, &room.room_id);
                let count = room.members.len();
                let initial = name
                    .chars()
                    .next()
                    .and_then(|ch| ch.to_uppercase().next())
                    .unwrap_or('G')
                    .to_string();
                let room_id = room.room_id.clone();
                let room_row = row()
                    .key(format!("group-room-{index}"))
                    .role("button")
                    .label(format!("Open group chat {name}"))
                    .checked(selected)
                    .focusable(true)
                    .press_on_return()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(8.0)
                    .fill(if selected {
                        p.selected
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(
                        1.0,
                        if selected {
                            p.border
                        } else {
                            Color::TRANSPARENT
                        },
                    )
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.open_group_room(&room_id))
                    .child(
                        el().size(26.0, 26.0)
                            .radius(7.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft)
                            .center()
                            .child(text(initial).font(SMALL_STRONG).color(p.text_muted)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(name.clone())
                                    .w_full()
                                    .truncate()
                                    .font(if selected { SMALL_STRONG } else { SMALL })
                                    .color(p.text),
                            )
                            .child(
                                text(format!(
                                    "{count} member{}",
                                    if count == 1 { "" } else { "s" }
                                ))
                                .font(SMALL_REGULAR)
                                .color(p.text_faint),
                            ),
                    );
                section = section.child(room_row);
            }
            if room_state.loading && !room_state.rooms.is_empty() {
                section = section.child(
                    text("Refreshing group chats…".to_owned())
                        .key("sidebar-groups-refreshing")
                        .role("status")
                        .w_full()
                        .wrap()
                        .px(8.0)
                        .py(4.0)
                        .font(SMALL)
                        .color(p.text_faint),
                );
            }
        }
    }
    section
}

fn sidebar(state: &State, p: &Palette, dark: bool) -> El {
    let header = row()
        .key("sidebar-header")
        .w_full()
        .items_center()
        .gap(10.0)
        .px(16.0)
        .pt(16.0)
        .pb(12.0)
        .child(
            el().key("sidebar-logo")
                .size(32.0, 32.0)
                .radius(8.0)
                .clip_rounded(8.0)
                .fill(p.panel_alt)
                .pixels_fit(branding::logo_pixels(), SurfaceFit::Fit)
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text("Hermes").font(BRAND).color(p.text))
                .child(text("Rune desktop").font(SMALL).color(p.text_faint)),
        )
        .child(if state.demo {
            badge("DEMO", p)
        } else {
            el().size(0.0, 0.0)
        });

    let archive_enabled = state.phase == Phase::Ready || state.demo;
    let archive_toggle = row().w_full().px(12.0).pt(6.0).child(
        button(
            "session-archive-toggle",
            if state.session_archive_view {
                "Back to chats"
            } else {
                "Archived"
            },
            p,
            ButtonKind::Secondary,
            archive_enabled,
            |s| s.toggle_session_archive_view(),
        )
        .w_full(),
    );

    let groups_toggle = row().w_full().px(12.0).pt(4.0).child(
        button(
            "open-groups-panel",
            "Group chats",
            p,
            ButtonKind::Secondary,
            true,
            |s| s.open_groups_panel(),
        )
        .w_full(),
    );

    let mut list = col().key("session-list").w_full().gap(3.0).px(10.0).py(4.0);
    if state.session_archive_view {
        if state.archived_sessions_loading && state.archived_sessions.is_empty() {
            list = list.child(
                row()
                    .key("archived-sessions-loading")
                    .w_full()
                    .px(8.0)
                    .py(10.0)
                    .child(
                        text("Loading archived sessions…")
                            .font(SMALL)
                            .color(p.text_faint),
                    ),
            );
        }
        if let Some(error) = &state.archived_sessions_error {
            list = list.child(
                row()
                    .key("archived-sessions-error")
                    .role("alert")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .child(
                        text(error.clone())
                            .font(SMALL)
                            .color(p.danger)
                            .w_full()
                            .wrap(),
                    ),
            );
        }
        if state.archived_sessions.is_empty() {
            if !state.archived_sessions_loading && state.archived_sessions_error.is_none() {
                list = list.child(
                    row().key("archived-empty").w_full().px(8.0).py(10.0).child(
                        text("No archived sessions.")
                            .font(SMALL)
                            .color(p.text_faint),
                    ),
                );
            }
        } else {
            for (index, session) in state.archived_sessions.iter().enumerate() {
                list = list.child(archived_session_row(index, session, state, p));
                if state.confirm_restore_session.as_deref() == Some(session.id.as_str()) {
                    list = list.child(archived_restore_panel(p));
                }
                if let Some(preview) = state
                    .archived_preview
                    .as_ref()
                    .filter(|preview| preview.id == session.id)
                {
                    list = list.child(archived_preview_panel(preview, p));
                }
            }
        }
        if state.archived_sessions_loading_more {
            list = list.child(
                row()
                    .key("archived-sessions-loading-more")
                    .w_full()
                    .center()
                    .py(9.0)
                    .child(
                        text("Loading more archived sessions…")
                            .font(SMALL)
                            .color(p.text_faint),
                    ),
            );
        } else if state.can_load_more_archived() {
            list = list.child(
                button(
                    "load-more-archived",
                    "Load more archived",
                    p,
                    ButtonKind::Secondary,
                    true,
                    |s| s.load_more_archived_sessions(),
                )
                .w_full(),
            );
        }
    } else {
        let visible = state.visible_sessions();
        if visible.is_empty() {
            let searching = !state.session_search.text.trim().is_empty();
            list = list.child(
                text(if searching {
                    "No sessions match this search."
                } else if state.phase == Phase::Ready {
                    "No sessions yet. Start a new chat."
                } else {
                    "Sessions appear after Hermes connects."
                })
                .font(SMALL)
                .color(p.text_faint)
                .w_full()
                .px(8.0)
                .py(10.0)
                .wrap(),
            );
        } else {
            let mut delete_rendered = false;
            let pinned_count = visible
                .iter()
                .filter(|session| state.is_session_pinned(&session.id))
                .count();
            for (index, session) in visible.iter().enumerate() {
                if index == 0 && pinned_count > 0 {
                    list = list.child(sidebar_section_label("pinned-sessions-header", "PINNED", p));
                }
                if index == pinned_count && pinned_count > 0 && pinned_count < visible.len() {
                    list = list.child(sidebar_section_label("sessions-recent-header", "RECENT", p));
                }
                list = list.child(session_row(index, session, state, p, dark));
                if state.confirm_delete.as_deref() == Some(session.id.as_str()) {
                    list = list.child(session_delete_panel(p));
                    delete_rendered = true;
                }
            }
            if !delete_rendered && state.confirm_delete.is_some() {
                list = list.child(session_delete_panel(p));
            }
        }
        if state.loading_more_sessions {
            list = list.child(
                row().w_full().center().py(9.0).child(
                    text("Loading more sessions…")
                        .font(SMALL)
                        .color(p.text_faint),
                ),
            );
        } else if state.can_load_more() {
            let load_more = row()
                .key("load-more-sessions")
                .role("button")
                .label("Load more sessions")
                .focusable(true)
                .press_on_return()
                .items_center()
                .h(26.0)
                .px(6.0)
                .radius(6.0)
                .fill(Color::TRANSPARENT)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .on_press(|s: &mut State| s.load_more_sessions())
                .child(
                    text("Load more sessions")
                        .font(SMALL_REGULAR)
                        .color(p.text_muted),
                );
            list = list.child(row().w_full().justify_end().pr(4.0).child(load_more));
        }
    }
    let list = col()
        .key("session-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list);

    let footer = connection_footer(state, p);

    let mut sidebar = col()
        .key("sidebar")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.sidebar)
        .child(header)
        .child(
            row()
                .w_full()
                .px(12.0)
                .pb(8.0)
                .child(profile_pill(state, p)),
        )
        .child(archive_toggle)
        .child(groups_toggle);

    let mut search_section = col().key("session-search-section").w_full();
    if !state.session_archive_view {
        search_section = search_section.child(
            row().w_full().px(12.0).pt(8.0).child(
                text_input(&state.session_search, TextStyle::new(12.5, 400.0).lh(18.0))
                    .key("session-search")
                    .label("Search sessions")
                    .placeholder("Search sessions…", p.text_faint)
                    .single_line()
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(34.0)
                    .px(10.0)
                    .py(7.0)
                    .radius(9.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| {
                        s.schedule_session_search();
                        &mut s.session_search
                    }),
            ),
        );
        if state.session_search_loading {
            search_section = search_section.child(
                row()
                    .key("session-search-loading")
                    .w_full()
                    .px(18.0)
                    .pt(6.0)
                    .child(
                        text("Searching all sessions…")
                            .font(SMALL)
                            .color(p.text_faint),
                    ),
            );
        }
        if let Some(error) = &state.session_search_error {
            search_section = search_section.child(
                row()
                    .key("session-search-error")
                    .w_full()
                    .px(18.0)
                    .pt(6.0)
                    .child(
                        text(error.clone())
                            .font(SMALL)
                            .color(p.danger)
                            .w_full()
                            .wrap(),
                    ),
            );
        }
    }
    sidebar = sidebar.child(search_section);
    if !state.session_archive_view {
        sidebar = sidebar.child(project_filter_section(state, p));
    }
    if !state.session_archive_view && state.active_group_capabilities_route().is_some() {
        sidebar = sidebar.child(sidebar_groups_section(state, p));
    }
    let mut section_header = row()
        .w_full()
        .px(18.0)
        .pt(12.0)
        .pb(6.0)
        .items_center()
        .gap(6.0)
        .child(
            text(if state.session_archive_view {
                "ARCHIVED SESSIONS"
            } else {
                "SESSIONS"
            })
            .grow(1.0)
            .font(TextStyle::new(10.5, 700.0).lh(14.0))
            .color(p.text_faint),
        );
    if state.session_archive_view {
        section_header = section_header.child(
            mini_action_button("archived-sessions-refresh", "Refresh", p)
                .on_press(|s: &mut State| s.refresh_archived_sessions()),
        );
    }
    sidebar = sidebar.child(section_header).child(list).child(footer);
    sidebar
}

fn sidebar_section_label(key: &str, label: &str, p: &Palette) -> El {
    row().key(key).w_full().px(8.0).pt(8.0).pb(2.0).child(
        text(label)
            .font(TextStyle::new(10.0, 700.0).lh(13.0))
            .color(p.text_faint),
    )
}

fn archived_session_row(index: usize, session: &SessionRow, state: &State, p: &Palette) -> El {
    let title = session.display_title().to_owned();
    let id = session.id.clone();
    let restoring = state.restoring_archived.as_deref() == Some(session.id.as_str());
    let mut meta = format!("Archived · {} messages", session.message_count);
    if let Some(label) = crate::session_source::source_label(&session.source) {
        meta = format!("{} · {}", label, meta);
    }
    let stamp = relative_time(session.recency());
    if !stamp.is_empty() {
        meta = format!("{} · {}", meta, stamp);
    }
    row()
        .key(format!("archived-session-row-{index}"))
        .w_full()
        .items_center()
        .gap(4.0)
        .pl(10.0)
        .pr(5.0)
        .radius(9.0)
        .fill(p.sidebar)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .py(5.0)
                .child(
                    text(title)
                        .w_full()
                        .truncate()
                        .font(BODY_STRONG)
                        .color(p.text_muted),
                )
                .child(
                    text(meta)
                        .w_full()
                        .truncate()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        )
        .child(
            mini_action_button(&format!("archived-session-preview-{index}"), "Preview", p)
                .on_press({
                    let id = id.clone();
                    move |s: &mut State| s.open_archived_preview(&id)
                }),
        )
        .child(
            mini_action_button(
                &format!("archived-session-restore-{index}"),
                if restoring { "Restoring…" } else { "Restore" },
                p,
            )
            .on_press(move |s: &mut State| s.request_restore_archived(&id)),
        )
}

/// Read-only transcript preview under an archived row. It has no composer and never selects
/// the session; Close only hides it.
fn archived_preview_panel(preview: &crate::state::ArchivedPreview, p: &Palette) -> El {
    let mut body = col().w_full().gap(4.0);
    if preview.loading {
        body = body.child(
            text("Loading preview…")
                .key("archived-preview-loading")
                .font(SMALL)
                .color(p.text_faint),
        );
    } else if let Some(error) = &preview.error {
        body = body.child(
            text(error.clone())
                .key("archived-preview-error")
                .font(SMALL)
                .color(p.danger)
                .w_full()
                .wrap(),
        );
    } else if preview.messages.is_empty() {
        body = body.child(
            text("This archived session has no messages.")
                .key("archived-preview-empty")
                .font(SMALL)
                .color(p.text_faint),
        );
    } else {
        for (index, (role, message)) in preview.messages.iter().enumerate() {
            body = body.child(
                col()
                    .key(format!("archived-preview-message-{index}"))
                    .w_full()
                    .gap(1.0)
                    .child(text(role.clone()).font(SMALL).color(p.text_faint))
                    .child(render_group_safe_markdown(
                        &format!("archived-preview-message-{index}-content"),
                        message,
                        p,
                    )),
            );
        }
        if preview.loading_older {
            body = body.child(
                text("Loading older messages…")
                    .key("archived-preview-loading-older")
                    .font(SMALL)
                    .color(p.text_faint),
            );
        } else if preview.has_more {
            body = body.child(
                mini_action_button("archived-preview-load-older", "Load older messages", p)
                    .on_press(|s: &mut State| s.load_older_archived_preview()),
            );
        }
        if let Some(error) = &preview.older_error {
            body = body.child(
                text(error.clone())
                    .key("archived-preview-older-error")
                    .font(SMALL)
                    .color(p.danger)
                    .w_full()
                    .wrap(),
            );
        }
    }
    col()
        .key("archived-preview-panel")
        .w_full()
        .gap(6.0)
        .px(9.0)
        .py(8.0)
        .radius(9.0)
        .fill(p.panel_alt)
        .border(1.0, p.border)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text("Read-only preview")
                        .grow(1.0)
                        .font(SMALL)
                        .color(p.text_muted),
                )
                .child(
                    mini_action_button("archived-preview-close", "Close", p)
                        .on_press(|s: &mut State| s.close_archived_preview()),
                ),
        )
        .child(body)
}

fn archived_restore_panel(p: &Palette) -> El {
    col()
        .key("archived-restore-panel")
        .w_full()
        .gap(5.0)
        .px(9.0)
        .py(8.0)
        .radius(9.0)
        .fill(p.panel_alt)
        .border(1.0, p.border)
        .child(
            text("Restore this session to your chats?")
                .font(SMALL)
                .color(p.text)
                .w_full()
                .wrap(),
        )
        .child(
            row()
                .items_center()
                .gap(5.0)
                .child(
                    mini_action_button("archived-restore-confirm", "Restore", p)
                        .on_press(|s: &mut State| s.confirm_restore_archived()),
                )
                .child(
                    mini_action_button("archived-restore-cancel", "Cancel", p)
                        .on_press(|s: &mut State| s.cancel_restore_archived()),
                ),
        )
}

fn session_row(index: usize, session: &SessionRow, state: &State, p: &Palette, dark: bool) -> El {
    let selected = state.selected.as_deref() == Some(session.id.as_str());
    // Gateway list rows mark any session active in the last 300s via `is_active`; that heuristic
    // is not a live turn. Only the selected session's in-flight local turn drives the spinner,
    // so it clears as soon as the turn completes.
    let working = state.busy && selected;
    let enabled = state.demo || state.phase == Phase::Ready;
    let renaming = selected && state.rename_open;
    let title = session.display_title().to_owned();
    let id = session.id.clone();
    let source_badge = crate::session_source::messaging_badge(&session.source);
    let compact = state.compact_session_list;
    let mut meta = format!("{} messages", session.message_count);
    if let Some(label) = crate::session_source::source_label(&session.source) {
        meta = format!("{} · {}", label, meta);
    }
    let stamp = relative_time(session.recency());
    if !compact && !stamp.is_empty() {
        meta = format!("{} · {}", meta, stamp);
    }
    let fill = if selected { p.selected } else { p.sidebar };
    let mut main = col()
        .key(format!("session-row-{index}"))
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .py(if renaming {
            7.0
        } else if compact {
            6.0
        } else {
            9.0
        });
    if !renaming {
        main = main
            .role("button")
            .label(if working {
                format!("Open session {title} (working)")
            } else {
                format!("Open session {title}")
            })
            .focusable(true)
            .press_on_return();
    }
    if renaming {
        main = main
            .child(
                text_input(&state.rename_draft, TextStyle::new(13.0, 500.0).lh(18.0))
                    .key("session-rename-input")
                    .label("Session title")
                    .placeholder("Session title", p.text_faint)
                    .single_line()
                    .select_all_on_focus(true)
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(30.0)
                    .px(7.0)
                    .py(5.0)
                    .radius(7.0)
                    .fill(p.panel)
                    .border(1.0, p.border)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.rename_draft)
                    .on_submit(|s: &mut State, _| s.commit_rename_session()),
            )
            .child(session_meta_row(index, source_badge, &meta, p))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(5.0)
                    .child(
                        mini_action_button("session-rename-save", "Save", p)
                            .on_press(|s: &mut State| s.commit_rename_session()),
                    )
                    .child(
                        mini_action_button("session-rename-cancel", "Cancel", p)
                            .on_press(|s: &mut State| s.cancel_rename_session()),
                    ),
            );
    } else {
        let mut title_row = row().w_full().items_center().gap(6.0).min_w(0.0);
        if working {
            title_row = title_row.child(
                Spinner::new()
                    .size(14.0)
                    .color(p.accent)
                    .essential(true)
                    .build(&Kit::neutral(dark))
                    .key(format!("session-spinner-{index}"))
                    .label(format!("{title} is working")),
            );
        }
        title_row = title_row.child(
            text(title.clone())
                .key(format!("session-title-{index}"))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(if compact {
                    if selected {
                        COMPACT_SESSION_STRONG
                    } else {
                        COMPACT_SESSION
                    }
                } else if selected {
                    BODY_STRONG
                } else {
                    BODY
                })
                .color(if selected { p.text } else { p.text_muted }),
        );
        if compact && !stamp.is_empty() {
            title_row = title_row.child(
                text(stamp.clone())
                    .key(format!("session-time-{index}"))
                    .font(COMPACT_SESSION_TIME)
                    .color(p.text_faint),
            );
        }
        main = main.child(title_row);
        if !compact {
            main = main.child(session_meta_row(index, source_badge, &meta, p));
        }
    }
    if enabled && !renaming {
        let open_id = id.clone();
        main = main.on_press(move |s: &mut State| s.select_session(&open_id));
    } else if !enabled && !renaming {
        main = main.disabled(true);
    }
    let mut card = row()
        .key(format!("session-card-{index}"))
        .w_full()
        .items_center()
        .gap(4.0)
        .pl(10.0)
        .pr(5.0)
        .radius(9.0)
        .fill(fill)
        .border(1.0, if selected { p.border } else { p.sidebar });
    if enabled && !renaming {
        let context_id = id.clone();
        card = card.on_secondary_press(
            move |s: &mut State, _press: PointerPress, _tx: &mut rune::Tx| {
                s.open_session_context_menu(&context_id, index);
            },
        );
    }
    card = card.child(main);
    if enabled && !renaming && !state.busy && !compact {
        let anchor = format!("session-menu-button-{index}");
        let open = state.session_menu_open && state.session_menu_anchor == anchor;
        let menu_id = id.clone();
        card = card.child(
            row()
                .key(format!("session-menu-button-{index}"))
                .role("button")
                .label(format!("Actions for {title}"))
                .expanded(open)
                .has_popup(HasPopup::Dialog)
                .controls("session-menu-popup")
                .focusable(true)
                .press_on_return()
                .size(28.0, 28.0)
                .center()
                .radius(7.0)
                .fill(if open { p.panel } else { Color::TRANSPARENT })
                .border(1.0, if open { p.border } else { Color::TRANSPARENT })
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .on_press(move |s: &mut State| s.toggle_session_menu_for(&menu_id, index))
                .child(
                    text("···")
                        .font(TextStyle::new(15.0, 700.0).lh(16.0))
                        .color(if selected { p.text_muted } else { p.text_faint }),
                ),
        );
    }
    if renaming {
        card = card.on_escape(|s: &mut State, _tx: &mut rune::Tx| s.cancel_rename_session());
    }
    card
}

fn session_meta_row(index: usize, badge: Option<SourceBadge>, meta: &str, p: &Palette) -> El {
    let mut line = row()
        .key(format!("session-meta-{index}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(5.0);
    if let Some(badge) = badge {
        let glyph = match badge.glyph {
            SourceGlyph::Icon(glyph) => icon(glyph, 12.0).color(p.text_faint).a11y_hidden(),
            SourceGlyph::Monogram(letter) => el()
                .size(13.0, 13.0)
                .center()
                .radius(3.0)
                .fill(p.text_faint)
                .child(
                    text(letter)
                        .font(TextStyle::new(9.0, 700.0).lh(11.0))
                        .color(p.sidebar),
                ),
        };
        line = line.child(
            row()
                .key(format!("session-source-badge-{index}"))
                .role("img")
                .label(badge.label)
                .size(14.0, 14.0)
                .center()
                .child(glyph),
        );
    }
    line.child(
        text(meta.to_owned())
            .grow(1.0)
            .min_w(0.0)
            .truncate()
            .font(SMALL)
            .color(p.text_faint),
    )
}

fn session_menu(state: &State, p: &Palette) -> El {
    let target_id = state
        .session_menu_session
        .as_deref()
        .or(state.selected.as_deref());
    let Some(session) = target_id.and_then(|id| {
        state
            .sessions
            .iter()
            .find(|row| row.id == id)
            .or_else(|| state.session_search_hits.iter().find(|row| row.id == id))
    }) else {
        return el();
    };
    let session_id = session.id.clone();
    let is_selected = state.selected.as_deref() == Some(session_id.as_str());
    let id = session.id.clone();
    let pin_id = session.id.clone();
    let pin_up_id = session.id.clone();
    let pin_down_id = session.id.clone();
    let archive_id = session.id.clone();
    let delete_id = session.id.clone();
    let pinned = state.is_session_pinned(&session.id);
    let pin_label = if pinned { "Unpin" } else { "Pin" };
    let anchor = if !state.session_menu_anchor.is_empty() {
        state.session_menu_anchor.clone()
    } else {
        let index = state
            .visible_sessions()
            .iter()
            .position(|row| row.id == session_id)
            .unwrap_or(0);
        format!("session-menu-button-{index}")
    };
    let (anchor_side, anchor_align) = if anchor.starts_with("session-card-") {
        (Side::Bottom, Align::Start)
    } else {
        (Side::Bottom, Align::End)
    };
    let menu_row = |key: &str, label: &str, danger: bool| {
        row()
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .press_on_return()
            .w_full()
            .items_center()
            .gap(8.0)
            .h(34.0)
            .px(10.0)
            .radius(7.0)
            .fill(Color::TRANSPARENT)
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .child(
                text(label)
                    .font(BODY)
                    .color(if danger { p.danger } else { p.text }),
            )
    };
    let mut menu = col()
        .key("session-menu-popup")
        .role("dialog")
        .label(format!("Actions for {}", session.display_title()))
        .w(220.0)
        .padding(6.0)
        .gap(2.0)
        .radius(12.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            16.0,
            30.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .anchored(anchor.clone(), anchor_side, anchor_align, 6.0)
        .modal(true, State::close_session_menu)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_session_menu())
        .focus_return(anchor);
    if is_selected {
        menu = menu.child(menu_row("session-menu-rename", "Rename…", false).on_press(
            |s: &mut State, tx: &mut rune::Tx| {
                s.close_session_menu();
                s.begin_rename_session();
                tx.focus("session-rename-input", true);
            },
        ));
    }
    menu = menu.child(menu_row("session-menu-pin", pin_label, false).on_press(
        move |s: &mut State| {
            s.close_session_menu();
            s.set_session_pinned(&pin_id, !pinned);
        },
    ));
    if pinned {
        menu = menu
            .child(
                menu_row("session-menu-pin-up", "Move pin up", false).on_press(
                    move |s: &mut State| {
                        s.close_session_menu();
                        s.move_pinned_session(&pin_up_id, -1);
                    },
                ),
            )
            .child(
                menu_row("session-menu-pin-down", "Move pin down", false).on_press(
                    move |s: &mut State| {
                        s.close_session_menu();
                        s.move_pinned_session(&pin_down_id, 1);
                    },
                ),
            );
    }
    if is_selected {
        let export_name = state.suggested_export_filename();
        let transcript_markdown = state.transcript_markdown();
        menu = menu
            .child(
                menu_row("session-menu-branch", "Branch", false).on_press(|s: &mut State| {
                    s.close_session_menu();
                    s.branch_current();
                }),
            )
            .child(
                menu_row("session-menu-compact", "Compact", false).on_press(|s: &mut State| {
                    s.close_session_menu();
                    s.compress_current(None);
                }),
            );
        menu = menu
            .child(
                menu_row("session-menu-copy-transcript", "Copy transcript", false).on_press(
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_session_menu();
                        tx.copy(&transcript_markdown);
                    },
                ),
            )
            .child(
                menu_row("session-menu-export", "Export transcript…", false).on_press(
                    move |s: &mut State, tx: &mut rune::Tx| {
                        s.close_session_menu();
                        let options = FileDialogOptions {
                            title: "Export transcript".into(),
                            file_name: Some(export_name.clone()),
                            confirm_label: Some("Export".into()),
                            ..Default::default()
                        };
                        tx.save_file(options, move |s: &mut State, result, tx| match result {
                            Ok(Some(path)) => {
                                s.export_session_to_path(&path);
                                tx.instant();
                            }
                            Ok(None) => {}
                            Err(error) => {
                                s.error = Some(format!("Export dialog unavailable: {error}"));
                                tx.instant();
                            }
                        });
                    },
                ),
            );
    }
    menu.child(
        menu_row("session-menu-copy-id", "Copy ID", false)
            .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(&id)),
    )
    .child(el().w_full().h(1.0).fill(p.border_soft).my(4.0))
    .child(
        menu_row("session-menu-archive", "Archive", false).on_press(move |s: &mut State| {
            s.close_session_menu();
            s.archive_session(&archive_id);
        }),
    )
    .child(
        menu_row("session-menu-delete", "Delete", true).on_press(move |s: &mut State| {
            s.close_session_menu();
            s.request_delete_session(&delete_id);
        }),
    )
}

fn connection_footer(state: &State, p: &Palette) -> El {
    let (dot, phase_color) = match state.phase {
        Phase::Ready => (p.success, p.text_muted),
        Phase::Connecting => (p.warning, p.text_muted),
        Phase::SignInRequired => (p.warning, p.warning),
        Phase::Disconnected => (p.danger, p.danger),
    };
    let host = if state.host.is_empty() {
        "Not connected".to_owned()
    } else {
        state.host.clone()
    };
    let mut footer = col()
        .key("connection")
        .w_full()
        .gap(8.0)
        .px(14.0)
        .py(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(
            button(
                "settings-button",
                "Settings",
                p,
                ButtonKind::Secondary,
                true,
                |s| s.toggle_settings(),
            )
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(host)
                                .w_full()
                                .truncate()
                                .font(SMALL_STRONG)
                                .color(p.text),
                        )
                        .child(
                            text(if state.demo {
                                "Demo fixtures · no gateway".to_owned()
                            } else {
                                state.phase.label().to_owned()
                            })
                            .font(SMALL)
                            .color(phase_color),
                        ),
                ),
        );
    if state.phase == Phase::Disconnected {
        // In demo scenes the press is a no-op: `start_connect` refuses to dial while `demo` is set.
        footer = footer.child(button(
            "retry-connect",
            "Retry connection",
            p,
            ButtonKind::Primary,
            true,
            |s| s.start_connect(),
        ));
    }
    footer
}

fn connecting_view(state: &State, p: &Palette, dark: bool) -> El {
    let spinner = Spinner::new()
        .size(34.0)
        .color(p.accent)
        .essential(true)
        .build(&Kit::neutral(dark))
        .key("connecting-spinner");
    let mut status = col()
        .key("connecting-view")
        .w_full()
        .max_w(460.0)
        .items_center()
        .gap(10.0)
        .child(spinner)
        .child(
            text("Connecting")
                .key("connecting-label")
                .font(H2)
                .color(p.text),
        )
        .child(
            text("Waiting for the Hermes gateway to accept this client.")
                .w_full()
                .wrap()
                .font(BODY)
                .color(p.text_muted)
                .center(),
        );
    if let Some(note) = state.note.as_deref()
        && !note.trim().is_empty()
    {
        status = status.child(
            text(note.to_owned())
                .key("connecting-note")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint)
                .center(),
        );
    }
    col()
        .key("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .center()
        .child(status)
}

fn disconnected_view(state: &State, p: &Palette) -> El {
    let mut status = col()
        .key("disconnected-view")
        .w_full()
        .max_w(560.0)
        .items_center()
        .gap(10.0);
    if let Some(error) = &state.error {
        status = status.child(banner(
            "error-banner",
            error,
            p.danger,
            p.danger_bg,
            p,
            state.phase == Phase::Disconnected && !state.demo,
        ));
    }
    status = status
        .child(
            text("Disconnected")
                .key("disconnected-label")
                .font(H2)
                .color(p.text),
        )
        .child(
            text("Hermes is not connected to the gateway yet. Retry the connection to open your chats.")
                .w_full()
                .wrap()
                .font(BODY)
                .color(p.text_muted)
                .center(),
        )
        .child(button(
            "main-retry-connect",
            "Retry connection",
            p,
            ButtonKind::Primary,
            true,
            |s| s.start_connect(),
        ));
    col()
        .key("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .center()
        .child(status)
}

fn main(state: &State, p: &Palette, dark: bool, reduced_motion: bool) -> El {
    if state.phase == Phase::SignInRequired
        && let Some(sign_in) = &state.sign_in
    {
        return col()
            .key("main")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .fill(p.bg)
            .child(sign_in_view(sign_in, p));
    }
    if state.phase == Phase::Connecting || state.loading_initial_chat {
        return connecting_view(state, p, dark);
    }
    if state.phase == Phase::Disconnected {
        return disconnected_view(state, p);
    }
    let header = chat_header(state, p);
    // Grow into the height left by the fixed header; `h_full` here would add a second full-window
    // height and push the composer below the bottom edge.
    let mut content = col().w_full().grow(1.0).min_h(0.0).fill(p.bg);
    if let Some(error) = &state.error {
        content = content.child(banner(
            "error-banner",
            error,
            p.danger,
            p.danger_bg,
            p,
            state.phase == Phase::Disconnected && !state.demo,
        ));
    } else if let Some(note) = &state.note {
        // While waiting on a reconnect backoff the user can cut the wait short and retry now.
        let retrying = state.is_waiting_to_reconnect();
        content = content.child(banner(
            "note-banner",
            note,
            p.text_muted,
            p.panel,
            p,
            retrying,
        ));
    }
    if state.pending_model_confirmation.is_some() {
        content = content.child(model_confirm_card(state, p));
    }
    if state.transcript_search_open {
        content = content.child(transcript_search_bar(state, p));
    }
    if let Some(target) = state.pending_external_link.as_deref() {
        content = content.child(external_link_confirm_card(target, p));
    }
    content = content
        .child(transcript(state, p, dark, reduced_motion))
        .child(composer(state, p));
    col()
        .key("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .child(header)
        .child(content)
}

fn chat_header(state: &State, p: &Palette) -> El {
    let subtitle = if state.demo {
        "Demo fixtures — no gateway connected".to_owned()
    } else if state.selected.is_some() {
        format!("{} · {}", state.phase.label(), state.host)
    } else if state.phase == Phase::Ready {
        "New conversation".to_owned()
    } else {
        format!("{} · {}", state.phase.label(), state.host)
    };
    let left_open = state.left_sidebar_open();
    let right_open = state.right_sidebar_open();
    row()
        .key("chat-header")
        .w_full()
        .h(64.0)
        .items_center()
        .gap(12.0)
        .px(16.0)
        .fill(p.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border_soft)
        .child(sidebar_toggle_button(
            "left-sidebar-toggle",
            if left_open {
                "Hide navigation sidebar"
            } else {
                "Show navigation sidebar"
            },
            &LEFT_PANEL_ICON,
            left_open,
            p,
            |s| s.toggle_left_sidebar(),
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(clip(&state.title, 110))
                        .key("chat-title")
                        .w_full()
                        .truncate()
                        .font(TITLE)
                        .color(p.text),
                )
                .child(
                    text(subtitle)
                        .key("chat-subtitle")
                        .w_full()
                        .truncate()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        )
        .child(status_pill(state, p))
        .child(sidebar_toggle_button(
            "right-sidebar-toggle",
            if right_open {
                "Hide right sidebar"
            } else {
                "Show right sidebar"
            },
            &RIGHT_PANEL_ICON,
            right_open,
            p,
            |s| s.toggle_right_sidebar(),
        ))
}

fn sidebar_toggle_button(
    key: &str,
    label: &str,
    icon_ref: &'static Icon,
    open: bool,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .size(32.0, 32.0)
        .center()
        .radius(8.0)
        .fill(if open {
            p.accent_soft
        } else {
            Color::TRANSPARENT
        })
        .border(1.0, if open { p.accent } else { Color::TRANSPARENT })
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(
            icon(icon_ref, 16.0)
                .color(if open { p.accent } else { p.text_muted })
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| on_press(s))
}

fn model_pill(state: &State, p: &Palette) -> El {
    let choice = state.displayed_model();
    let label = match &choice {
        Some(choice) => choice.label(),
        None if state.model_catalog_loading => "Loading models…".to_owned(),
        None => "Choose model".to_owned(),
    };
    let enabled = !state.busy && (state.phase == Phase::Ready || state.demo);
    let open = state.model_picker_open;
    let mut pill = row()
        .key("model-pill")
        .role("button")
        .label(format!("Model: {label}. Change model"))
        .expanded(open)
        .has_popup(HasPopup::Dialog)
        .controls("model-picker")
        .focusable(enabled)
        .press_on_return()
        .items_center()
        .gap(6.0)
        .h(28.0)
        .px(9.0)
        .radius(8.0)
        .fill(if open { p.selected } else { Color::TRANSPARENT })
        .border(1.0, if open { p.border } else { Color::TRANSPARENT })
        .child(
            el().size(7.0, 7.0)
                .radius(3.5)
                .fill(if enabled { p.accent } else { p.text_faint }),
        )
        .child(text(clip(&label, 42)).font(SMALL_STRONG).color(if enabled {
            p.text
        } else {
            p.text_faint
        }))
        .child(text("▾").font(SMALL).color(p.text_muted));
    if enabled {
        pill = pill
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(|s: &mut State| {
                if s.model_picker_open {
                    s.close_model_picker();
                } else {
                    s.open_model_picker();
                }
            });
    } else {
        pill = pill.disabled(true);
    }
    pill
}

fn model_picker(state: &State, p: &Palette) -> El {
    let query = state.model_search.text.trim().to_lowercase();
    let current = state.displayed_model();
    let choosing_for_new_chat = state.selected.is_none() && state.runtime_session.is_none();
    let mut list = col().key("model-list").w_full().gap(2.0);
    let mut matched_models = 0usize;

    let is_current = |provider: &str, model: &str| {
        current.as_ref().is_some_and(|choice| {
            choice.model == model && (choice.provider == provider || choice.provider.is_empty())
        })
    };

    // Recent picks first, like the original Hermes/OpenCode menus; hidden while searching so a
    // query never shows duplicates.
    if query.is_empty() && !state.recent_models.is_empty() {
        let mut recent = col().key("model-recent-group").w_full().gap(2.0).child(
            row()
                .w_full()
                .px(10.0)
                .pt(8.0)
                .pb(3.0)
                .child(text("Recent").font(SMALL_STRONG).color(p.text_muted)),
        );
        for (index, choice) in state.recent_models.iter().enumerate() {
            let selected = is_current(&choice.provider, &choice.model);
            let provider = choice.provider.clone();
            let model = choice.model.clone();
            recent = recent.child(
                row()
                    .key(format!("model-recent-{index}"))
                    .role("button")
                    .label(format!(
                        "Use {} from {}",
                        choice.model, choice.provider_label
                    ))
                    .checked(selected)
                    .focusable(true)
                    .press_on_return()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .h(34.0)
                    .px(10.0)
                    .radius(8.0)
                    .fill(if selected { p.accent_soft } else { p.panel })
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| {
                        s.choose_model(provider.clone(), model.clone());
                    })
                    .child(
                        text(if selected { "✓" } else { "" })
                            .w(14.0)
                            .font(SMALL_STRONG)
                            .color(p.accent),
                    )
                    .child(
                        text(choice.model.clone())
                            .font(if selected { SMALL_STRONG } else { BODY })
                            .color(p.text)
                            .shrink()
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        text(choice.provider_label.clone())
                            .font(SMALL)
                            .color(p.text_faint),
                    )
                    .child(el().grow(1.0))
                    .child(if selected {
                        text("Current").font(SMALL).color(p.accent)
                    } else {
                        text("").font(SMALL).color(p.text_faint)
                    }),
            );
        }
        list = list.child(recent);
    }

    for (provider_index, provider) in state.model_providers.iter().enumerate() {
        let provider_label = if provider.name.trim().is_empty() {
            provider.slug.clone()
        } else {
            provider.name.clone()
        };
        let provider_matches = query.is_empty()
            || provider_label.to_lowercase().contains(&query)
            || provider.slug.to_lowercase().contains(&query);
        let models: Vec<(usize, &String)> = provider
            .models
            .iter()
            .enumerate()
            .filter(|(_, model)| provider_matches || model.to_lowercase().contains(&query))
            .collect();
        if models.is_empty() {
            continue;
        }
        matched_models += models.len();
        let unauthenticated = provider.authenticated == Some(false);
        let mut heading = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .px(10.0)
            .pt(10.0)
            .pb(3.0)
            .child(
                text(provider_label.clone())
                    .font(SMALL_STRONG)
                    .color(p.text_muted),
            )
            .child(
                text(format!("{} models", provider.models.len()))
                    .font(SMALL)
                    .color(p.text_faint),
            )
            .child(el().grow(1.0));
        if unauthenticated
            || provider
                .warning
                .as_deref()
                .is_some_and(|w| !w.trim().is_empty())
        {
            heading = heading.child(
                text(
                    provider
                        .warning
                        .clone()
                        .filter(|w| !w.trim().is_empty())
                        .unwrap_or_else(|| "not authenticated".to_owned()),
                )
                .font(SMALL)
                .color(p.warning),
            );
        }
        let mut group = col()
            .key(format!("model-group-{provider_index}"))
            .w_full()
            .gap(2.0)
            .child(heading);
        for (model_index, model) in models {
            let selected = is_current(&provider.slug, model);
            let requested_provider = provider.slug.clone();
            let requested_model = model.clone();
            group = group.child(
                row()
                    .key(format!("model-option-{provider_index}-{model_index}"))
                    .role("button")
                    .label(format!("Use {model} from {provider_label}"))
                    .checked(selected)
                    .focusable(true)
                    .press_on_return()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .h(34.0)
                    .px(10.0)
                    .radius(8.0)
                    .fill(if selected { p.accent_soft } else { p.panel })
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| {
                        s.choose_model(requested_provider.clone(), requested_model.clone());
                    })
                    .child(
                        text(if selected { "✓" } else { "" })
                            .w(14.0)
                            .font(SMALL_STRONG)
                            .color(p.accent),
                    )
                    .child(
                        text(model.clone())
                            .font(if selected { SMALL_STRONG } else { BODY })
                            .color(if unauthenticated {
                                p.text_muted
                            } else {
                                p.text
                            })
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(if selected {
                        text("Current").font(SMALL).color(p.accent)
                    } else {
                        text("").font(SMALL).color(p.text_faint)
                    }),
            );
        }
        list = list.child(group);
    }

    if matched_models == 0 {
        let message = if state.model_providers.is_empty() && state.model_catalog_loading {
            "Loading models…"
        } else if state.model_providers.is_empty() {
            "No models are available for this profile. Configure a provider in Hermes first."
        } else {
            "No models match your search."
        };
        list = list.child(
            text(message)
                .w_full()
                .wrap()
                .font(BODY)
                .color(p.text_muted)
                .padding(12.0),
        );
    }

    let search = text_input(&state.model_search, TextStyle::new(14.0, 400.0).lh(20.0))
        .key("model-search")
        .label("Search models")
        .placeholder("Search providers or models", p.text_faint)
        .single_line()
        .autofocus()
        .color(p.text)
        .selection_color(p.selection)
        .grow(1.0)
        .min_w(0.0)
        .h(36.0)
        .px(10.0)
        .py(7.0)
        .radius(9.0)
        .fill(p.panel_alt)
        .border(1.0, p.border)
        .focus_border(p.accent)
        .on_edit(|s: &mut State| &mut s.model_search);

    let refresh_label = if state.model_catalog_loading {
        "Refreshing…"
    } else {
        "Refresh"
    };
    let refresh_enabled = !state.demo && !state.model_catalog_loading && !state.busy;
    let mut refresh = row()
        .key("model-refresh")
        .role("button")
        .label("Refresh models from gateway")
        .focusable(refresh_enabled)
        .press_on_return()
        .h(36.0)
        .px(10.0)
        .items_center()
        .radius(9.0)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(text(refresh_label).font(SMALL).color(p.text_muted));
    if refresh_enabled {
        refresh = refresh
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(|s: &mut State| s.refresh_model_catalog());
    } else {
        refresh = refresh.disabled(true);
    }

    let footer = if choosing_for_new_chat {
        "New chat · picked model carries to later new chats"
    } else {
        "Applies to this conversation · running turns pick it up when they end"
    };

    col()
        .key("model-picker")
        .role("dialog")
        .labelled_by("model-picker-title")
        .w(480.0)
        .padding(10.0)
        .gap(8.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            18.0,
            36.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .anchored("composer-shell", Side::Top, Align::Start, 8.0)
        .modal(true, State::close_model_picker)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_model_picker())
        .focus_return("model-pill")
        .child(
            row()
                .key("model-picker-title")
                .w_full()
                .items_center()
                .gap(8.0)
                .child(search)
                .child(refresh),
        )
        .child(
            col()
                .key("model-list-scroll")
                .w_full()
                .h(330.0)
                .radius(10.0)
                .fill(p.panel)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .padding(4.0)
                .child(list)
                .scroll_bar_styled(avatar_scroll_bar(p)),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .px(4.0)
                .pb(2.0)
                .child(
                    text(footer)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL)
                        .color(p.text_faint),
                )
                .child(text("Esc").font(SMALL).color(p.text_faint)),
        )
}

fn options_pill(state: &State, p: &Palette) -> El {
    let caps = state.displayed_model_capabilities();
    let has_model = state.displayed_model().is_some();
    let has_options = caps.is_some_and(|caps| caps.reasoning || caps.fast);
    let label = if !has_model {
        "Options".to_owned()
    } else if let Some(caps) = caps {
        if !has_options {
            "No options".to_owned()
        } else {
            let mut parts = Vec::new();
            if caps.reasoning {
                parts
                    .push(effort_short_label(&resolved_effort(&state.reasoning_effort)).to_owned());
            }
            if caps.fast && state.fast_mode {
                parts.push("Fast".to_owned());
            }
            if parts.is_empty() {
                "Standard".to_owned()
            } else {
                parts.join(" · ")
            }
        }
    } else if state.model_catalog_loading {
        "Options…".to_owned()
    } else {
        "No options".to_owned()
    };
    let enabled = has_options
        && !state.busy
        && !state.model_option_busy
        && (state.phase == Phase::Ready || state.demo);
    let open = state.model_options_open;
    let mut pill = row()
        .key("options-pill")
        .role("button")
        .label(format!("Model options: {label}. Change options"))
        .expanded(open)
        .has_popup(HasPopup::Dialog)
        .controls("model-options-popup")
        .focusable(enabled)
        .press_on_return()
        .items_center()
        .gap(6.0)
        .h(28.0)
        .px(9.0)
        .radius(8.0)
        .fill(if open { p.selected } else { Color::TRANSPARENT })
        .border(1.0, if open { p.border } else { Color::TRANSPARENT })
        .child(text(clip(&label, 24)).font(SMALL_STRONG).color(if enabled {
            p.text
        } else {
            p.text_faint
        }))
        .child(
            text("▾")
                .font(SMALL)
                .color(if enabled { p.text_muted } else { p.text_faint }),
        );
    if enabled {
        pill = pill
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(|s: &mut State| s.toggle_model_options());
    } else {
        pill = pill.disabled(true);
    }
    pill
}

fn toggle_track(on: bool, p: &Palette) -> El {
    let knob =
        el().size(14.0, 14.0)
            .radius(7.0)
            .fill(if on { p.accent_text } else { p.text_muted });
    let mut track = row()
        .w(34.0)
        .h(20.0)
        .items_center()
        .px(3.0)
        .radius(10.0)
        .fill(if on { p.accent } else { p.panel_alt })
        .border(1.0, if on { p.accent } else { p.border });
    if on {
        track = track.child(el().grow(1.0)).child(knob);
    } else {
        track = track.child(knob).child(el().grow(1.0));
    }
    track
}

fn model_options_popup(state: &State, p: &Palette) -> El {
    let Some(choice) = state.displayed_model() else {
        return el();
    };
    let caps = state.displayed_model_capabilities();
    let reasoning = caps.is_some_and(|caps| caps.reasoning);
    let can_disable_reasoning = caps
        .and_then(|caps| caps.can_disable_reasoning)
        .unwrap_or(true);
    let resolved = resolved_effort(&state.reasoning_effort);
    let thinking_on = resolved != "none";
    let fast_on = state.fast_mode;
    let fast_supported = caps.is_some_and(|caps| caps.fast) || (caps.is_some() && state.fast_mode);
    let show_thinking = reasoning && can_disable_reasoning;
    let locked =
        state.busy || state.model_option_busy || (state.phase != Phase::Ready && !state.demo);
    let effort_choices: Vec<&'static str> =
        match caps.and_then(|caps| caps.reasoning_efforts.as_ref()) {
            Some(declared) if !declared.is_empty() => {
                let filtered: Vec<&'static str> = REASONING_EFFORTS
                    .iter()
                    .copied()
                    .filter(|level| {
                        declared
                            .iter()
                            .any(|value| value.eq_ignore_ascii_case(level))
                    })
                    .collect();
                if filtered.is_empty() {
                    REASONING_EFFORTS.to_vec()
                } else {
                    filtered
                }
            }
            _ => REASONING_EFFORTS.to_vec(),
        };

    let mut body = col()
        .key("model-options-body")
        .w_full()
        .gap(2.0)
        .child(
            text(format!("Effort · {}", choice.model))
                .key("model-options-title")
                .w_full()
                .truncate()
                .font(TextStyle::new(14.5, 650.0).lh(20.0))
                .color(p.text)
                .px(8.0)
                .pt(4.0)
                .pb(6.0),
        )
        .child(el().w_full().h(1.0).fill(p.border_soft).mb(4.0));

    let mut has_any = false;
    if show_thinking || fast_supported {
        has_any = true;
        body = body.child(
            row()
                .w_full()
                .px(8.0)
                .pt(2.0)
                .pb(3.0)
                .child(text("Options").font(SMALL_STRONG).color(p.text_muted)),
        );
        if show_thinking {
            let mut thinking = row()
                .key("option-thinking")
                .role("switch")
                .label("Thinking")
                .checked(thinking_on)
                .focusable(!locked)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(10.0)
                .h(34.0)
                .px(8.0)
                .radius(8.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    text("Thinking")
                        .font(BODY)
                        .color(if locked { p.text_faint } else { p.text })
                        .grow(1.0),
                )
                .child(toggle_track(thinking_on, p));
            if locked {
                thinking = thinking.disabled(true);
            } else {
                thinking = thinking.on_press(|s: &mut State| s.toggle_model_thinking());
            }
            body = body.child(thinking);
        }
        if fast_supported {
            let mut fast = row()
                .key("option-fast")
                .role("switch")
                .label("Fast")
                .checked(fast_on)
                .focusable(!locked)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(10.0)
                .h(34.0)
                .px(8.0)
                .radius(8.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    text("Fast")
                        .font(BODY)
                        .color(if locked { p.text_faint } else { p.text })
                        .grow(1.0),
                )
                .child(toggle_track(fast_on, p));
            if locked {
                fast = fast.disabled(true);
            } else {
                fast = fast.on_press(|s: &mut State| s.toggle_model_fast());
            }
            body = body.child(fast);
        }
        body = body.child(el().w_full().h(1.0).fill(p.border_soft).my(4.0));
    }

    if reasoning {
        has_any = true;
        body = body.child(
            row()
                .w_full()
                .px(8.0)
                .pt(2.0)
                .pb(3.0)
                .child(text("Effort").font(SMALL_STRONG).color(p.text_muted)),
        );
        for level in effort_choices {
            let selected = thinking_on && resolved == level;
            let level_owned = level.to_owned();
            let mut option = row()
                .key(format!("model-option-effort-{level}"))
                .role("menuitemradio")
                .label(effort_label(level))
                .checked(selected)
                .focusable(!locked)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(8.0)
                .h(31.0)
                .px(8.0)
                .radius(8.0)
                .fill(p.panel)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(
                    text(effort_label(level))
                        .font(if selected { BODY_STRONG } else { BODY })
                        .color(if locked { p.text_faint } else { p.text })
                        .grow(1.0),
                )
                .child(
                    text(if selected { "✓" } else { "" })
                        .font(SMALL_STRONG)
                        .color(p.accent),
                );
            if locked {
                option = option.disabled(true);
            } else {
                option = option.on_press(move |s: &mut State| s.set_model_effort(&level_owned));
            }
            body = body.child(option);
        }
    }

    if !has_any {
        let message = if caps.is_none() && state.model_catalog_loading {
            "Loading model capabilities…"
        } else {
            "This model reports no adjustable options."
        };
        body = body.child(
            text(message)
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .px(8.0)
                .py(10.0),
        );
    }

    let status = if state.model_option_busy {
        "Updating…"
    } else if locked && state.busy {
        "Finish the current turn to change options"
    } else if state.selected.is_none() && state.runtime_session.is_none() && !state.demo {
        "Applies when the new chat starts"
    } else if state.demo {
        "Demo fixture · no gateway call"
    } else {
        "Applies to the current model"
    };

    col()
        .key("model-options-popup")
        .role("dialog")
        .labelled_by("model-options-title")
        .w(262.0)
        .padding(8.0)
        .gap(0.0)
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            16.0,
            30.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .anchored("composer-shell", Side::Top, Align::Start, 8.0)
        .modal(true, State::close_model_options)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_model_options())
        .focus_return("options-pill")
        .child(body)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .px(8.0)
                .pt(6.0)
                .child(
                    text(status)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL)
                        .color(p.text_faint),
                )
                .child(text("Esc").font(SMALL).color(p.text_faint)),
        )
}

fn status_pill(state: &State, p: &Palette) -> El {
    let (dot, label, fg) = if state.busy {
        (
            p.accent,
            if state.can_stop {
                "Streaming"
            } else {
                "Starting…"
            },
            p.accent,
        )
    } else {
        match state.phase {
            Phase::Ready => (
                p.success,
                if state.demo { "Demo" } else { "Ready" },
                p.text_muted,
            ),
            Phase::Connecting => (p.warning, "Connecting…", p.text_muted),
            Phase::SignInRequired => (p.warning, "Sign in required", p.warning),
            Phase::Disconnected => (p.danger, "Offline", p.danger),
        }
    };
    row()
        .key("status-pill")
        .items_center()
        .gap(6.0)
        .px(10.0)
        .py(6.0)
        .radius(999.0)
        .fill(if state.busy { p.accent_soft } else { p.panel })
        .border(1.0, if state.busy { p.accent } else { p.border_soft })
        .child(el().size(7.0, 7.0).radius(3.5).fill(dot))
        .child(text(label).font(SMALL_STRONG).color(fg))
}

fn banner(key: &str, message: &str, fg: Color, bg: Color, p: &Palette, show_retry: bool) -> El {
    let mut content = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .px(24.0)
        .py(9.0)
        .fill(bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border_soft)
        .child(
            text(message.to_owned())
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .font(SMALL)
                .color(fg),
        );
    if show_retry {
        content = content.child(button(
            "banner-retry",
            "Retry",
            p,
            ButtonKind::Secondary,
            true,
            |s| s.start_connect(),
        ));
    }
    col().key(key).w_full().child(content)
}

fn sign_in_view(sign_in: &SignInState, p: &Palette) -> El {
    let submitting = sign_in.submitting;
    let show_password = sign_in.can_password();
    let show_oauth = sign_in.supports_native_oauth() || sign_in.uses_oauth() || !show_password;
    let field_style = TextStyle::new(14.0, 400.0).lh(20.0);

    let mut card = col()
        .key("signin-card")
        .w_full()
        .max_w(470.0)
        .gap(14.0)
        .padding(26.0)
        .radius(16.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .child(
            row().w_full().items_center().gap(12.0)
                .child(el().size(42.0, 42.0).radius(12.0).fill(p.accent).center().child(text("H").font(BRAND).color(p.accent_text)))
                .child(col().grow(1.0).min_w(0.0).gap(2.0)
                    .child(text(if sign_in.reauth { "Sign in again" } else { "Sign in to Hermes" }).font(H2).color(p.text))
                    .child(text(format!("{} · {}", sign_in.display_host, sign_in.provider_label())).w_full().truncate().font(SMALL).color(p.text_faint))),
        )
        .child(
            text(if show_password {
                "This gateway requires a username and password. They are sent only to the gateway you entered."
            } else {
                "This gateway uses browser sign-in. Hermes opens your browser and waits for the sign-in to finish."
            })
            .w_full().wrap().font(BODY).color(p.text_muted),
        );

    if sign_in.reauth {
        card = card.child(
            col()
                .key("signin-reauth")
                .w_full()
                .px(12.0)
                .py(9.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(
                    text(sign_in.reauth_message.clone().unwrap_or_else(|| {
                        "Your session expired. Sign in again to continue.".to_owned()
                    }))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.warning),
                ),
        );
    }

    if let Some(error) = &sign_in.error {
        card = card.child(
            col()
                .key("signin-error")
                .w_full()
                .px(12.0)
                .py(9.0)
                .radius(9.0)
                .fill(p.danger_bg)
                .border(1.0, p.danger)
                .child(
                    text(error.clone())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                ),
        );
    }

    if show_password {
        let username = text_input(&sign_in.username, field_style)
            .key("signin-username")
            .label("Username")
            .placeholder("Username", p.text_faint)
            .required(true)
            .single_line()
            .color(p.text)
            .selection_color(p.selection)
            .w_full()
            .h(44.0)
            .px(12.0)
            .py(11.0)
            .radius(10.0)
            .fill(p.panel_alt)
            .border(1.0, p.border)
            .disabled(submitting)
            .on_edit(|s: &mut State| {
                &mut s
                    .sign_in
                    .as_mut()
                    .expect("sign-in field only exists while signing in")
                    .username
            })
            .on_submit(|s: &mut State, tx: &mut rune::Tx| {
                if s.sign_in
                    .as_ref()
                    .is_some_and(|form| !form.password.text.is_empty())
                {
                    s.begin_sign_in();
                } else {
                    tx.focus("signin-password", true);
                }
            });
        let password = text_input(&sign_in.password, field_style)
            .key("signin-password")
            .label("Password")
            .placeholder("Password", p.text_faint)
            .required(true)
            .single_line()
            .color(p.text)
            .selection_color(p.selection)
            .w_full()
            .h(44.0)
            .px(12.0)
            .py(11.0)
            .radius(10.0)
            .fill(p.panel_alt)
            .border(1.0, p.border)
            .disabled(submitting)
            .on_edit(|s: &mut State| {
                &mut s
                    .sign_in
                    .as_mut()
                    .expect("sign-in field only exists while signing in")
                    .password
            })
            .on_submit(|s: &mut State, _| s.begin_sign_in());

        let submit_enabled = sign_in.ready_to_submit();
        let mut submit = el()
            .key("signin-submit")
            .role("button")
            .label("Sign in")
            .focusable(submit_enabled)
            .press_on_return()
            .h(44.0)
            .px(18.0)
            .center()
            .radius(10.0)
            .fill(if submit_enabled {
                p.accent
            } else {
                p.panel_alt
            })
            .border(
                1.0,
                if submit_enabled {
                    p.accent
                } else {
                    p.border_soft
                },
            )
            .child(
                text(if submitting && !sign_in.oauth_waiting() {
                    "Signing in…"
                } else {
                    "Sign in"
                })
                .font(SMALL_STRONG)
                .color(if submit_enabled {
                    p.accent_text
                } else {
                    p.text_faint
                }),
            );
        if submit_enabled {
            submit = submit.on_press(|s: &mut State| s.begin_sign_in());
        } else {
            submit = submit.disabled(true);
        }

        card = card
            .child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(
                        text("USERNAME")
                            .font(TextStyle::new(10.5, 700.0).lh(14.0))
                            .color(p.text_faint),
                    )
                    .child(username),
            )
            .child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(
                        text("PASSWORD")
                            .font(TextStyle::new(10.5, 700.0).lh(14.0))
                            .color(p.text_faint),
                    )
                    .child(password),
            )
            .child(
                row().w_full().items_center().gap(10.0).child(submit).child(
                    text("Your password is used only for this sign-in and is not saved.")
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
            );
    }

    if show_oauth {
        let oauth_enabled = !submitting && sign_in.supports_native_oauth();
        let oauth_label = format!("Sign in with browser ({})", sign_in.oauth_provider_label());
        let mut oauth = el()
            .key("signin-oauth")
            .role("button")
            .label("Sign in with browser")
            .focusable(oauth_enabled)
            .press_on_return()
            .h(44.0)
            .px(18.0)
            .center()
            .radius(10.0)
            .fill(if oauth_enabled { p.accent } else { p.panel_alt })
            .border(
                1.0,
                if oauth_enabled {
                    p.accent
                } else {
                    p.border_soft
                },
            )
            .child(
                text(if sign_in.oauth_waiting() {
                    "Waiting for browser sign-in…"
                } else {
                    "Sign in with browser"
                })
                .font(SMALL_STRONG)
                .color(if oauth_enabled {
                    p.accent_text
                } else {
                    p.text_faint
                }),
            );
        if oauth_enabled {
            oauth = oauth.on_press(|s: &mut State| s.begin_oauth_sign_in());
        } else {
            oauth = oauth.disabled(true);
        }

        card = card.child(
            col()
                .w_full()
                .gap(10.0)
                .child(
                    text(oauth_label)
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted),
                )
                .child(oauth),
        );

        let selected = sign_in
            .cloud_regions
            .iter()
            .find(|region| region.id == sign_in.cloud_region);
        let endpoint = selected.map_or_else(
            || "region not in the list".to_owned(),
            |region| region.base_url.clone(),
        );
        // Regions that cannot mint a gateway socket ticket need a Hermes Cloud agent id.
        let needs_agent = selected.is_some_and(|region| !region.supports_socket_ticket);
        let mut choices = row().w_full().gap(6.0).flex_wrap();
        for region in sign_in.cloud_regions.iter().take(CLOUD_REGION_BUTTON_LIMIT) {
            let id = region.id.clone();
            choices = choices.child(settings_choice_button(
                &format!("signin-cloud-region-{}", region.id),
                &region.label,
                region.id == sign_in.cloud_region,
                p,
                move |s: &mut State| s.set_signin_cloud_region(&id),
            ));
        }
        let mut region_block = col()
            .key("signin-cloud-region")
            .w_full()
            .gap(6.0)
            .child(
                text(format!("Device sign-in endpoint · {endpoint}"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
            )
            .child(choices);
        if sign_in.cloud_regions_loading {
            region_block = region_block.child(
                text("Loading regions from the portal…")
                    .key("signin-cloud-regions-loading")
                    .font(SMALL)
                    .color(p.text_muted),
            );
        }
        if let Some(error) = &sign_in.cloud_regions_error {
            region_block = region_block.child(
                text(error.clone())
                    .key("signin-cloud-regions-error")
                    .role("alert")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger),
            );
        }
        region_block = region_block.child(agent_action_button(
            "signin-cloud-regions-refresh",
            "Refresh regions",
            !submitting && !sign_in.cloud_regions_loading,
            p,
            |s: &mut State| s.refresh_signin_cloud_regions(),
        ));
        if needs_agent {
            region_block = region_block.child(
                text_input(&sign_in.cloud_agent, field_style)
                    .key("signin-cloud-agent")
                    .label("Hermes Cloud agent")
                    .placeholder("Agent id (needed for Portal regions)", p.text_faint)
                    .single_line()
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(36.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(9.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border)
                    .disabled(submitting)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .sign_in
                            .as_mut()
                            .expect("sign-in field only exists while signing in")
                            .cloud_agent
                    }),
            );
        }
        card = card.child(region_block);
        if !submitting && sign_in.supports_native_oauth() {
            card = card.child(
                row().w_full().gap(8.0).child(
                    el().key("signin-device")
                        .role("button")
                        .label("Sign in with device code")
                        .focusable(true)
                        .press_on_return()
                        .h(36.0)
                        .px(14.0)
                        .center()
                        .radius(9.0)
                        .fill(p.panel_alt)
                        .border(1.0, p.border)
                        .child(
                            text("Use device code (Portal/cloud)")
                                .font(SMALL_STRONG)
                                .color(p.text),
                        )
                        .on_press(|s: &mut State| s.begin_device_sign_in()),
                ),
            );
        }
        if let Some(device) = &sign_in.device_login {
            card = card.child(
                col()
                    .key("signin-device-waiting")
                    .w_full()
                    .gap(6.0)
                    .px(12.0)
                    .py(10.0)
                    .radius(10.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .child(
                        text("Open the verification page and enter this code:")
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted),
                    )
                    .child(
                        text(device.user_code.clone())
                            .key("signin-device-code")
                            .font(TextStyle::new(20.0, 700.0).lh(26.0).mono())
                            .color(p.accent),
                    )
                    .child(
                        text(
                            device
                                .verification_uri_complete
                                .clone()
                                .unwrap_or_else(|| device.verification_uri.clone()),
                        )
                        .key("signin-device-url")
                        .w_full()
                        .wrap()
                        .font(TextStyle::new(11.5, 400.0).lh(17.0).mono())
                        .color(p.text_muted),
                    ),
            );
        }
        if let Some(url) = &sign_in.oauth_url {
            let mut cancel = el()
                .key("signin-oauth-cancel")
                .role("button")
                .label("Cancel sign-in")
                .focusable(true)
                .press_on_return()
                .h(36.0)
                .px(14.0)
                .center()
                .radius(8.0)
                .fill(p.panel_alt)
                .border(1.0, p.border)
                .child(text("Cancel").font(SMALL_STRONG).color(p.text));
            cancel = cancel.on_press(|s: &mut State| s.cancel_oauth_sign_in());

            card = card.child(
                col()
                    .key("signin-oauth-waiting")
                    .w_full()
                    .gap(8.0)
                    .px(12.0)
                    .py(10.0)
                    .radius(10.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .child(
                        text("Waiting for browser sign-in to complete.")
                            .w_full()
                            .wrap()
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text("If the browser did not open, copy this link and open it manually:")
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted),
                    )
                    .child(
                        row()
                            .w_full()
                            .items_start()
                            .gap(6.0)
                            .child(
                                text(url.clone())
                                    .key("signin-oauth-url")
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .wrap()
                                    .font(TextStyle::new(11.5, 400.0).lh(17.0).mono())
                                    .color(p.accent),
                            )
                            .child({
                                let copy_url = url.clone();
                                mini_action_button("signin-oauth-copy", "Copy link", p).on_press(
                                    move |_: &mut State, tx: &mut rune::Tx| tx.copy(&copy_url),
                                )
                            }),
                    )
                    .child(cancel),
            );
        } else if !sign_in.supports_native_oauth() {
            card = card.child(
                text("This gateway does not advertise native browser sign-in.")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
            );
        }
    }

    el().key("signin")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .center()
        .child(card)
}

fn chat_panel_max_width(state: &State) -> f32 {
    state.chat_width.max_width().unwrap_or(100_000.0)
}

fn transcript(state: &State, p: &Palette, dark: bool, reduced_motion: bool) -> El {
    let transcript_key = format!(
        "transcript-{}-{}",
        state.selected.as_deref().unwrap_or("new"),
        state.transcript_epoch()
    );
    let mut column = col()
        .key("transcript-column")
        .w_full()
        .max_w(chat_panel_max_width(state))
        .self_center()
        .gap(14.0);

    if state.loading_history {
        column = column.child(
            text("Loading transcript…")
                .font(BODY)
                .color(p.text_faint)
                .py(24.0),
        );
    } else if state.timeline.is_empty() {
        column = column.child(welcome(state, p));
    } else {
        let entries = state.timeline.entries();
        let last_user = state.timeline.last_editable_prompt_index();
        let media_generation = state.media.render_generation();
        let media_players_signature = state.media_players_signature();
        let active_profile = state.profiles.iter().find(|row| row.name == state.profile);
        let avatar_version = agent_avatar::avatar_visual_version(
            active_profile,
            state.avatar_photos.render_generation(),
        );
        let now = unix_now_seconds();
        let preview_mode = match state.tool_action_preview_mode {
            ToolActionPreview::Separate => 0_u8,
            ToolActionPreview::Inline => 1_u8,
        };
        let search_active =
            state.transcript_search_open && !state.transcript_search.text.trim().is_empty();
        let search_current_hit = state
            .transcript_search_hits
            .get(state.transcript_search_index)
            .copied();
        let mut index = state.transcript_render_start();
        while index < entries.len() {
            let entry = &entries[index];
            if matches!(entry.role, EntryRole::Tool | EntryRole::Reasoning)
                && let Some(group) = state.timeline.tool_group_at(index)
            {
                let first_id = entry.id.clone();
                let group_state_key = format!("{}:{first_id}", state.transcript_epoch());
                let open = state.tool_group_expanded(&group_state_key);
                let slots = &entries[index..group.end];
                let preview_entry = if !open
                    && let Some(preview) = state.active_tool_action_preview(now)
                    && preview.group_key == group_state_key
                {
                    slots.iter().find(|entry| entry.id == preview.entry_id)
                } else {
                    None
                };
                let preview_id = preview_entry.map(|entry| entry.id.as_str());
                let epoch = state.transcript_epoch();
                let expanded_actions: Vec<bool> = slots
                    .iter()
                    .map(|entry| {
                        let action_key = format!("{epoch}:{}", entry.id);
                        match entry.role {
                            EntryRole::Tool => state.tool_action_expanded(&action_key),
                            EntryRole::Reasoning => state.thought_expanded(&action_key),
                            _ => false,
                        }
                    })
                    .collect();
                let viewer_matched = state
                    .image_viewer
                    .as_ref()
                    .map(|viewer| viewer.matched.as_str());
                let version = (
                    (dark, reduced_motion, open, group.running),
                    (
                        group.started_at.map(f64::to_bits),
                        group.duration_seconds.map(f64::to_bits),
                    ),
                    (preview_mode, preview_id),
                    (media_generation, &media_players_signature),
                    viewer_matched,
                    expanded_actions,
                    slots
                        .iter()
                        .map(|entry| {
                            (
                                entry.role as u8,
                                entry.status as u8,
                                entry.streaming,
                                entry.text.as_str(),
                                (
                                    entry.title.as_deref(),
                                    entry.detail.as_deref(),
                                    entry.tool_name.as_deref(),
                                    entry.args.as_ref(),
                                ),
                                (
                                    entry.result.as_ref(),
                                    entry.error.as_deref(),
                                    entry.attachments.as_slice(),
                                    entry.attachment_previews.as_slice(),
                                ),
                                entry.timestamp.map(f64::to_bits),
                                entry.finished_at.map(f64::to_bits),
                            )
                        })
                        .collect::<Vec<_>>(),
                );
                let memo_id = format!("{transcript_key}-tool-group-{first_id}");
                let widget_key = memo_id.clone();
                let rendered = memo(memo_id, version, || {
                    tool_group(
                        widget_key,
                        group_state_key,
                        open,
                        (state.tool_action_preview_mode, preview_entry),
                        group,
                        slots,
                        state,
                        p,
                        dark,
                        reduced_motion,
                    )
                });
                let group_highlighted = search_active
                    && state
                        .transcript_search_hits
                        .iter()
                        .any(|hit| *hit >= index && *hit < group.end);
                column = column.child(if group_highlighted {
                    let current =
                        search_current_hit.is_some_and(|hit| hit >= index && hit < group.end);
                    transcript_search_highlight(
                        format!("transcript-search-hit-{index}"),
                        current,
                        p,
                        rendered,
                    )
                } else {
                    rendered
                });
                index = group.end;
                continue;
            }
            let show_edit = last_user == Some(index) && !state.busy;
            let show_regenerate = last_user.is_some_and(|user| index > user) && !state.busy;
            let thought_open = entry.role == EntryRole::Reasoning
                && state.thought_expanded(&format!("{}:{}", state.transcript_epoch(), entry.id));
            let process_open = entry.role == EntryRole::Process
                && state.process_notice_expanded(&format!(
                    "{}:{}",
                    state.transcript_epoch(),
                    entry.id
                ));
            let stream_line = state.stream_reveal_line(entry);
            let viewer_in_entry = state.image_viewer.as_ref().is_some_and(|viewer| {
                viewer
                    .matched
                    .starts_with(&format!("entry-{index}-{}-", entry.id))
            });
            // Unchanged entries reuse their built Rune subtree instead of re-parsing Markdown,
            // re-highlighting code and recreating widgets on every keystroke or token delta.
            let version = (
                (dark, reduced_motion, avatar_version, viewer_in_entry),
                entry.role as u8,
                entry.status as u8,
                entry.streaming,
                entry.text.as_str(),
                (
                    entry.title.as_deref(),
                    entry.detail.as_deref(),
                    entry.notice.map(|notice| notice as u8),
                    entry.error.as_deref(),
                    entry.retry_prompt.as_deref(),
                ),
                (
                    entry.attachments.as_slice(),
                    entry.attachment_previews.as_slice(),
                    entry.reactions.as_slice(),
                    entry.interrupted,
                ),
                (
                    show_edit,
                    show_regenerate,
                    thought_open,
                    process_open,
                    stream_line,
                ),
                (media_generation, &media_players_signature),
                entry.result.as_ref(),
            );
            let memo_id = format!("{transcript_key}-entry-{index}-{}", entry.id);
            let rendered = memo(memo_id, version, || {
                render_entry(
                    index,
                    entry,
                    state,
                    p,
                    show_edit,
                    show_regenerate,
                    dark,
                    reduced_motion,
                )
            });
            let highlighted = search_active && state.transcript_search_hits.contains(&index);
            column = column.child(if highlighted {
                transcript_search_highlight(
                    format!("transcript-search-hit-{index}"),
                    search_current_hit == Some(index),
                    p,
                    rendered,
                )
            } else {
                rendered
            });
            if let Some(pending) = state
                .pending_branch_message
                .as_ref()
                .filter(|pending| pending.entry_id == entry.id)
            {
                column = column.child(branch_confirm_card(pending.label.as_str(), state, p));
            }
            index += 1;
        }
    }

    if let Some(pending) = &state.pending_approval {
        column = column.child(approval_card(pending, state, p));
    }
    if let Some(pending) = &state.pending_clarify {
        column = column.child(clarify_card(pending, state, p));
    }
    if let Some(pending) = &state.pending_server_request {
        column = column.child(server_request_card(pending, state, p));
    }
    for (index, consent) in state.device.consents.iter().enumerate() {
        if state.runtime_session.as_deref() == Some(consent.session_id.as_str()) {
            column = column.child(device_consent_card(index, consent, state, p));
        }
    }
    let viewport = col()
        .key(transcript_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_anchor()
        .scroll_edge_fade(18.0)
        .px(24.0)
        .py(22.0)
        .fill(p.bg)
        .child(column);
    // Native overlay scroll bar: hidden at rest, fading in over the transcript on hover,
    // fading out after the pointer leaves, with no background trough.
    let bar = ScrollBarStyle::native(p.text_faint, p.text_muted)
        .inside()
        .width(6.0)
        .hover_width(8.0)
        .track_inset(6.0)
        .min_thumb(36.0)
        .fade(
            Curve::tween(0.16, Easing::EASE),
            Curve::tween(0.24, Easing::EASE),
        );
    viewport.scroll_bar_styled(bar)
}

fn transcript_search_highlight(key: String, current: bool, p: &Palette, child: El) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .fill(if current { p.accent_soft } else { p.panel })
        .border(1.0, if current { p.accent } else { p.border_soft })
        .child(child)
}

fn transcript_search_button(
    key: &str,
    glyph: &str,
    label: &str,
    p: &Palette,
    enabled: bool,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let mut element = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .press_on_return()
        .size(26.0, 26.0)
        .center()
        .radius(7.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(glyph)
                .font(TextStyle::new(13.0, 600.0).lh(17.0))
                .color(if enabled { p.text_muted } else { p.text_faint }),
        );
    if enabled {
        element = element
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State| on_press(s));
    } else {
        element = element.disabled(true);
    }
    element
}

fn transcript_search_bar(state: &State, p: &Palette) -> El {
    let query = state.transcript_search.text.trim();
    let hits = state.transcript_search_hits.len();
    let count = if query.is_empty() {
        String::new()
    } else if hits == 0 {
        "0/0".to_owned()
    } else {
        format!("{}/{}", state.transcript_search_index + 1, hits)
    };
    let has_hits = hits > 0;
    row()
        .key("transcript-search-bar")
        .role("search")
        .label("Search conversation")
        .w_full()
        .px(24.0)
        .pt(10.0)
        .pb(2.0)
        .fill(p.bg)
        .child(
            row()
                .w_full()
                .max_w(chat_panel_max_width(state))
                .self_center()
                .items_center()
                .gap(6.0)
                .px(8.0)
                .py(6.0)
                .radius(10.0)
                .fill(p.panel)
                .border(1.0, p.border_soft)
                .child(
                    text_input(
                        &state.transcript_search,
                        TextStyle::new(13.0, 400.0).lh(18.0),
                    )
                    .key("transcript-search-input")
                    .label("Search conversation")
                    .placeholder("Search in conversation…", p.text_faint)
                    .single_line()
                    .color(p.text)
                    .selection_color(p.selection)
                    .grow(1.0)
                    .min_w(0.0)
                    .h(30.0)
                    .px(9.0)
                    .py(6.0)
                    .radius(8.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.transcript_search)
                    .on_input_change(|s: &mut State, _tx: &mut rune::Tx| {
                        s.transcript_search_changed();
                    })
                    .on_input_key(
                        |s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx| {
                            if event.mods.ctrl
                                || event.mods.cmd
                                || event.mods.alt
                                || event.mods.logo
                            {
                                return false;
                            }
                            match event.key {
                                rune::Key::Escape => {
                                    s.close_transcript_search();
                                    tx.instant();
                                    true
                                }
                                rune::Key::Enter => {
                                    let delta = if event.mods.shift { -1 } else { 1 };
                                    s.transcript_search_next(delta);
                                    tx.instant();
                                    true
                                }
                                _ => false,
                            }
                        },
                    ),
                )
                .child(
                    text(count)
                        .key("transcript-search-count")
                        .font(SMALL)
                        .color(p.text_faint),
                )
                .child(transcript_search_button(
                    "transcript-search-prev",
                    "↑",
                    "Previous match",
                    p,
                    has_hits,
                    |s| s.transcript_search_next(-1),
                ))
                .child(transcript_search_button(
                    "transcript-search-next",
                    "↓",
                    "Next match",
                    p,
                    has_hits,
                    |s| s.transcript_search_next(1),
                ))
                .child(transcript_search_button(
                    "transcript-search-close",
                    "×",
                    "Close search",
                    p,
                    true,
                    |s| s.close_transcript_search(),
                )),
        )
}

fn welcome(state: &State, p: &Palette) -> El {
    let hints: [(&str, &str); 3] = [
        (
            "Explain this repository",
            "Give me a tour of the codebase and where the main entry points live.",
        ),
        (
            "Summarize today's sessions",
            "List what I worked on today and the open threads I should pick up.",
        ),
        (
            "Draft a migration plan",
            "Outline how to port a feature from the Electron app to the Rune client.",
        ),
    ];
    let mut suggestions = col().w_full().gap(8.0).pt(8.0);
    for (index, (title, prompt)) in hints.into_iter().enumerate() {
        let prompt = prompt.to_owned();
        let prompt_for_input = prompt.clone();
        let enabled = state.phase == Phase::Ready || state.demo;
        suggestions = suggestions.child(
            col()
                .key(format!("suggestion-{index}"))
                .role("button")
                .label(title)
                .focusable(true)
                .press_on_return()
                .w_full()
                .gap(2.0)
                .px(14.0)
                .py(11.0)
                .radius(11.0)
                .fill(p.panel)
                .border(1.0, p.border_soft)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .disabled(!enabled)
                .on_press(move |s: &mut State| {
                    s.draft = TextEdit::new(prompt_for_input.clone());
                    s.note = Some(
                        "Prompt placed in the composer — review it before sending.".to_owned(),
                    );
                })
                .child(text(title).font(BODY_STRONG).color(p.text))
                .child(text(prompt).font(SMALL).color(p.text_muted).w_full().wrap()),
        );
    }

    col()
        .key("welcome")
        .w_full()
        .max_w(600.0)
        .self_center()
        .items_center()
        .gap(10.0)
        .pt(54.0)
        .child(
            el()
                .size(48.0, 48.0)
                .radius(14.0)
                .fill(p.accent_soft)
                .border(1.0, p.accent)
                .center()
                .child(text("H").font(TextStyle::new(22.0, 700.0).lh(28.0)).color(p.accent)),
        )
        .child(text("Where should we start?").font(H2).color(p.text).pt(4.0))
        .child(
            text(if state.phase == Phase::Disconnected {
                "Hermes is offline. Retry the connection, then pick up where you left off."
            } else if state.demo {
                "This is the built-in demo scene. Nothing you type here leaves the process."
            } else {
                "Ask Hermes anything. The composer accepts multi-line prompts; the gateway keeps the session history."
            })
            .font(BODY)
            .color(p.text_muted)
            .w_full()
            .wrap()
            .align(Align::Center),
        )
        .child(suggestions)
}

#[allow(clippy::too_many_arguments)]
fn process_row(
    key: String,
    action_state_key: String,
    expanded: bool,
    entry: &Entry,
    state: &State,
    p: &Palette,
) -> El {
    let title = entry
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| "Background process finished".to_owned());
    let report = entry.text.trim();
    let expandable = !report.is_empty();
    let mut header = row()
        .w_full()
        .h(28.0)
        .items_center()
        .gap(7.0)
        .px(4.0)
        .radius(6.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(if expandable {
            icon(&glyphs::CHEVRON_DOWN, 12.0)
                .key(format!("{key}-caret"))
                .color(p.text_faint)
                .icon_rotation(if expanded {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                })
                .motion(Spring::new(0.18, 0.0))
                .a11y_hidden()
        } else {
            el().size(12.0, 12.0)
        })
        .child(icon(&TERMINAL_ICON, 14.0).color(p.text_faint).a11y_hidden())
        .child(
            text(title.clone())
                .key(format!("{key}-title"))
                .font(SMALL_STRONG)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if expandable {
        header = header
            .key(format!("process-toggle-{}", entry.id))
            .role("button")
            .label(format!(
                "{title}. {} output",
                if expanded { "Hide" } else { "Show" }
            ))
            .expanded(expanded)
            .focusable(true)
            .press_on_return()
            .on_press(move |s: &mut State| s.toggle_process_notice(&action_state_key));
    }
    let mut card = col()
        .key(key.clone())
        .w_full()
        .gap(if expandable && expanded { 6.0 } else { 0.0 })
        .child(header);
    if expandable && expanded {
        if entry.notice == Some(EntryNotice::AsyncDelegation) {
            card = card.child(
                col()
                    .key(format!("{key}-report"))
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(10.0)
                    .radius(8.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .child(render_markdown(
                        &format!("{key}-report-md"),
                        report,
                        state,
                        p,
                    )),
            );
        } else {
            card = card.child(
                col()
                    .key(format!("{key}-console"))
                    .w_full()
                    .min_w(0.0)
                    .radius(8.0)
                    .clip_rounded(8.0)
                    .fill(p.code_bg)
                    .border(1.0, p.border_soft)
                    .px(12.0)
                    .py(10.0)
                    .child(
                        text(report.to_owned())
                            .key(format!("process-output-{}", entry.id))
                            .w_full()
                            .wrap()
                            .font(CODE)
                            .color(p.text_muted)
                            .selectable(true)
                            .selection_color(p.selection),
                    ),
            );
        }
    }
    card
}

#[allow(clippy::too_many_arguments)]
fn render_entry(
    index: usize,
    entry: &Entry,
    state: &State,
    p: &Palette,
    show_edit: bool,
    show_regenerate: bool,
    dark: bool,
    reduced_motion: bool,
) -> El {
    let key = format!("entry-{index}-{}", entry.id);
    match entry.role {
        EntryRole::User => {
            let bubble_key = format!("{key}-bubble");
            let mut content = col().gap(6.0).max_w(640.0).min_w(0.0);
            if !entry.attachments.is_empty() {
                let mut attachment_col = col().gap(6.0).w_full();
                let mut chips = row().gap(6.0).flex_wrap().w_full();
                let mut has_chips = false;
                for (attachment_index, name) in entry.attachments.iter().enumerate() {
                    let preview_key = entry
                        .attachment_previews
                        .get(attachment_index)
                        .map(String::as_str)
                        .filter(|key| !key.is_empty());
                    if let Some(preview_key) = preview_key {
                        match state.media_entry(preview_key).map(|entry| &entry.status) {
                            Some(MediaStatus::Ready(image)) => {
                                let dims = image
                                    .intrinsic_size()
                                    .or_else(|| image.size().map(|[w, h]| [w as f32, h as f32]));
                                if let Some([width, height]) =
                                    dims.filter(|[w, h]| *w > 0.0 && *h > 0.0)
                                {
                                    let max_w = 240.0;
                                    let max_h = 180.0;
                                    let scale = (max_w / width).min(max_h / height).min(1.0);
                                    let display_w = (width * scale).max(1.0);
                                    let display_h = (height * scale).max(1.0);
                                    let matched_id =
                                        format!("{key}-attachment-{attachment_index}-img");
                                    let open_source = preview_key.to_owned();
                                    let open_name = name.clone();
                                    let open_matched = matched_id.clone();
                                    let menu_source = preview_key.to_owned();
                                    let menu_matched = matched_id.clone();
                                    attachment_col = attachment_col.child(
                                        col()
                                            .key(format!(
                                                "{key}-attachment-{attachment_index}-frame"
                                            ))
                                            .padding(3.0)
                                            .radius(12.0)
                                            .fill(p.panel_alt)
                                            .border(1.0, p.border_soft)
                                            .child(
                                                el().key(matched_id.clone())
                                                    .w(display_w)
                                                    .h(display_h)
                                                    .radius(9.0)
                                                    .clip_rounded(9.0)
                                                    .pixels_fit(image.pixels(), SurfaceFit::Fit)
                                                    .role("button")
                                                    .label(format!(
                                                        "Open attached image {open_name} full size"
                                                    ))
                                                    .focusable(true)
                                                    .press_on_return()
                                                    .cursor(Cursor::Pointer)
                                                    .matched(matched_id)
                                                    .on_press(
                                                        move |s: &mut State, _tx: &mut rune::Tx| {
                                                            s.open_image_viewer(
                                                                open_source.clone(),
                                                                open_matched.clone(),
                                                            );
                                                        },
                                                    )
                                                    .on_secondary_press(
                                                        move |s: &mut State,
                                                              _press: PointerPress,
                                                              _tx: &mut rune::Tx| {
                                                            s.open_image_context_menu(
                                                                menu_source.clone(),
                                                                menu_matched.clone(),
                                                            );
                                                        },
                                                    ),
                                            ),
                                    );
                                    continue;
                                }
                            }
                            Some(MediaStatus::Loading) | None => {
                                attachment_col = attachment_col.child(
                                    row()
                                        .px(8.0)
                                        .py(5.0)
                                        .radius(8.0)
                                        .fill(p.panel_alt)
                                        .border(1.0, p.border_soft)
                                        .child(
                                            text(format!("Decoding {}…", clip(name, 24)))
                                                .font(SMALL)
                                                .color(p.text_muted),
                                        ),
                                );
                                continue;
                            }
                            Some(MediaStatus::Failed(_)) => {}
                        }
                    }
                    has_chips = true;
                    chips = chips.child(
                        row()
                            .px(7.0)
                            .py(3.0)
                            .radius(6.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft)
                            .child(
                                text(clip(name, 28))
                                    .font(SMALL)
                                    .color(p.text_muted)
                                    .selectable(true)
                                    .selection_color(p.selection),
                            ),
                    );
                }
                if has_chips {
                    attachment_col = attachment_col.child(chips);
                }
                content = content.child(attachment_col);
            }
            content = content.child(
                inline_text(parse_inline(&entry.text), BODY, p, p.text).key(format!("{key}-text")),
            );
            let mut actions = row().items_center().gap(4.0);
            let copy_text = entry.text.clone();
            actions = actions.child(
                entry_action_button(format!("copy-entry-{index}"), "Copy", p)
                    .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(&copy_text)),
            );
            actions = actions.child(
                entry_action_button(format!("branch-entry-{index}"), "Branch from here", p)
                    .on_press(move |s: &mut State| s.request_branch_from_message(index)),
            );
            if show_edit {
                actions = actions.child(
                    entry_action_button(format!("edit-entry-{index}"), "Edit", p)
                        .on_press(move |s: &mut State| s.begin_edit(index)),
                );
            }
            let mut end_col = col()
                .items_end()
                .max_w(660.0)
                .gap(4.0)
                .child(
                    col()
                        .key(bubble_key)
                        .max_w(640.0)
                        .min_w(0.0)
                        .px(14.0)
                        .py(10.0)
                        .radius(15.0)
                        .fill(p.user_bubble)
                        .border(1.0, p.border_soft)
                        .selection_group(true)
                        .freeze_while_selected(true)
                        .child(content),
                )
                .child(actions);
            if let Some(reactions) =
                reaction_badge_row(&format!("{key}-user-reactions"), &entry.reactions, p)
            {
                end_col = end_col.child(reactions);
            }
            row().key(key).w_full().justify_end().child(end_col)
        }
        EntryRole::Assistant => {
            let avatar = agent_avatar_for_name(state, &state.profile, 28.0, p);
            let revealing = entry.streaming || state.stream_revealing(entry);
            let visible = state.stream_visible_text(entry);
            let body = if revealing {
                render_markdown_view(&key, visible, state, p, true)
            } else {
                render_markdown(&key, &entry.text, state, p)
            };
            let mut bubbles = col().grow(1.0).min_w(0.0).gap(7.0).child(
                col()
                    .key(format!("{key}-body"))
                    .w_full()
                    .px(16.0)
                    .py(13.0)
                    .radius(14.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .selection_group(true)
                    .freeze_while_selected(true)
                    .child(body),
            );
            if entry.streaming {
                bubbles = bubbles.child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .pl(4.0)
                        .child(el().size(6.0, 6.0).radius(3.0).fill(p.accent))
                        .child(text("Streaming…").font(SMALL).color(p.accent)),
                );
            } else {
                let mut actions = row().items_center().gap(4.0).pl(4.0);
                let copy_text = entry.text.clone();
                actions = actions.child(
                    entry_action_button(format!("copy-entry-{index}"), "Copy", p)
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(&copy_text)),
                );
                actions = actions.child(
                    entry_action_button(format!("branch-entry-{index}"), "Branch from here", p)
                        .on_press(move |s: &mut State| s.request_branch_from_message(index)),
                );
                if show_regenerate {
                    actions = actions.child(
                        entry_action_button(format!("regenerate-entry-{index}"), "Regenerate", p)
                            .on_press(move |s: &mut State| s.regenerate_at(index)),
                    );
                }
                bubbles = bubbles.child(actions);
                if entry.interrupted {
                    bubbles = bubbles.child(
                        row()
                            .items_center()
                            .gap(6.0)
                            .pl(4.0)
                            .child(text("Response stopped").font(SMALL).color(p.text_faint)),
                    );
                }
                if let Some(reactions) =
                    reaction_badge_row(&format!("{key}-assistant-reactions"), &entry.reactions, p)
                {
                    bubbles = bubbles.child(reactions);
                }
            }
            row()
                .key(key)
                .w_full()
                .items_start()
                .gap(10.0)
                .child(avatar)
                .child(bubbles)
        }
        EntryRole::Reasoning => {
            let action_key = format!("{}:{}", state.transcript_epoch(), entry.id);
            let expanded = state.thought_expanded(&action_key);
            thought_row(key, action_key, expanded, entry, state, p, reduced_motion)
        }
        EntryRole::Tool => {
            let action_key = format!("{}:{}", state.transcript_epoch(), entry.id);
            let expanded = state.tool_action_expanded(&action_key);
            tool_row(
                key,
                action_key,
                expanded,
                entry,
                state,
                p,
                dark,
                reduced_motion,
            )
        }
        EntryRole::Process => {
            let action_key = format!("{}:{}", state.transcript_epoch(), entry.id);
            let expanded = state.process_notice_expanded(&action_key);
            process_row(key, action_key, expanded, entry, state, p)
        }
        EntryRole::System => system_entry(key, entry, p),
    }
}

fn reaction_badge_row(key: &str, reactions: &[String], p: &Palette) -> Option<El> {
    if reactions.is_empty() {
        return None;
    }
    let mut row_el = row()
        .key(format!("{key}-reactions"))
        .items_center()
        .gap(4.0)
        .flex_wrap();
    for (index, emoji) in reactions.iter().enumerate() {
        row_el = row_el.child(
            text(emoji.clone())
                .key(format!("{key}-reaction-{index}"))
                .font(SMALL)
                .color(p.text)
                .px(6.0)
                .py(2.0)
                .radius(6.0)
                .fill(p.panel_alt),
        );
    }
    Some(row_el)
}

fn system_entry(key: String, entry: &Entry, p: &Palette) -> El {
    match entry.notice {
        Some(EntryNotice::FailedTurn) => {
            let mut card = col()
                .key(key.clone())
                .w_full()
                .max_w(700.0)
                .self_center()
                .gap(5.0)
                .px(14.0)
                .py(11.0)
                .radius(11.0)
                .fill(p.danger_bg)
                .border(1.0, p.danger)
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(
                                entry
                                    .title
                                    .clone()
                                    .unwrap_or_else(|| "Turn failed".to_owned()),
                            )
                            .font(SMALL_STRONG)
                            .color(p.danger),
                        )
                        .child(
                            el().grow(1.0)
                                .min_w(0.0)
                                .h(1.0)
                                .fill(p.danger)
                                .opacity(0.35),
                        ),
                );
            if let Some(error) = entry
                .error
                .as_deref()
                .map(str::trim)
                .filter(|error| !error.is_empty())
            {
                card = card.child(
                    text(error.to_owned())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text)
                        .selectable(true)
                        .selection_color(p.selection),
                );
            }
            if let Some(detail) = entry
                .detail
                .as_deref()
                .map(str::trim)
                .filter(|detail| !detail.is_empty() && Some(*detail) != entry.error.as_deref())
            {
                card = card.child(
                    text(detail.to_owned())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted)
                        .selectable(true)
                        .selection_color(p.selection),
                );
            }
            let notice_text = entry.text.trim();
            if !notice_text.is_empty() && entry.error.as_deref().map(str::trim) != Some(notice_text)
            {
                card = card.child(
                    text(notice_text.to_owned())
                        .w_full()
                        .wrap()
                        .font(SMALL_REGULAR)
                        .color(p.text_muted)
                        .selectable(true)
                        .selection_color(p.selection),
                );
            }
            if let Some(prompt) = entry.retry_prompt.clone() {
                let retry = entry_action_button(format!("{key}-retry"), "Send it again", p)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.retry_failed_turn(prompt.clone());
                        tx.instant();
                    });
                card = card.child(row().w_full().items_center().gap(8.0).child(retry));
            }
            row().w_full().justify_center().child(card)
        }
        Some(EntryNotice::ContentRefused) => row().key(key.clone()).w_full().justify_end().child(
            col()
                .max_w(640.0)
                .min_w(0.0)
                .gap(5.0)
                .px(14.0)
                .py(10.0)
                .radius(14.0)
                .fill(p.panel_alt)
                .border(1.0, p.border)
                .child(
                    text(entry.text.clone())
                        .w_full()
                        .wrap()
                        .font(BODY)
                        .color(p.text_muted)
                        .selectable(true)
                        .selection_color(p.selection),
                )
                .child(
                    text(entry.detail.clone().unwrap_or_else(|| {
                        "This reply was refused by a safety filter.".to_owned()
                    }))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger),
                ),
        ),
        Some(EntryNotice::PluginCard) => {
            let directive = entry
                .result
                .as_ref()
                .and_then(|value| value.pointer("/directive"));
            let name = directive
                .and_then(|value| value.get("name"))
                .and_then(serde_json::Value::as_str)
                .or(entry.title.as_deref())
                .unwrap_or("Plugin card");
            let mut card = col()
                .key(key.clone())
                .w_full()
                .max_w(700.0)
                .self_center()
                .gap(5.0)
                .px(14.0)
                .py(11.0)
                .radius(11.0)
                .fill(p.panel)
                .border(1.0, p.border_soft)
                .child(
                    text(name.to_owned())
                        .font(TextStyle::new(11.0, 700.0).lh(15.0))
                        .color(p.accent),
                )
                .child(
                    inline_text(parse_inline(&entry.text), BODY, p, p.text)
                        .key(format!("{key}-text")),
                );
            if let Some(attrs) = directive
                .and_then(|value| value.get("attrs"))
                .and_then(serde_json::Value::as_object)
                .filter(|attrs| !attrs.is_empty())
            {
                let summary = attrs
                    .iter()
                    .filter_map(|(key, value)| value.as_str().map(|value| format!("{key}={value}")))
                    .collect::<Vec<_>>()
                    .join(" · ");
                if !summary.is_empty() {
                    card = card.child(
                        text(summary)
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted)
                            .selectable(true)
                            .selection_color(p.selection),
                    );
                }
            }
            row().w_full().child(card)
        }
        Some(EntryNotice::AgentMessage) => {
            let sender = entry.title.clone().unwrap_or_else(|| "agent".to_owned());
            let mut card = col()
                .key(key.clone())
                .w_full()
                .max_w(700.0)
                .self_center()
                .items_center()
                .gap(5.0)
                .child(
                    text(format!("Message from {sender}"))
                        .font(SMALL)
                        .color(p.text_muted),
                );
            if !entry.text.trim().is_empty() {
                card = card.child(
                    col()
                        .w_full()
                        .max_w(560.0)
                        .px(12.0)
                        .py(8.0)
                        .radius(9.0)
                        .fill(p.panel)
                        .border(1.0, p.border_soft)
                        .child(
                            inline_text(parse_inline(&entry.text), SMALL_REGULAR, p, p.text)
                                .key(format!("{key}-text")),
                        ),
                );
            }
            row().w_full().justify_center().child(card)
        }
        Some(EntryNotice::SlashStatus) => {
            let command = entry.title.clone().unwrap_or_default();
            let output = entry.text.trim().to_owned();
            let multiline = output.contains('\n');
            let tabular = multiline && usage_gauge(&output);
            let body = if multiline {
                text(output.clone())
                    .w_full()
                    .wrap()
                    .font(if tabular { CODE } else { SMALL_REGULAR })
                    .color(p.text_muted)
                    .selectable(true)
                    .selection_color(p.selection)
            } else {
                text(output.clone())
                    .font(SMALL)
                    .color(p.text_muted)
                    .selectable(true)
                    .selection_color(p.selection)
            };
            let mut line = row()
                .key(key.clone())
                .w_full()
                .max_w(700.0)
                .self_center()
                .gap(6.0)
                .child(
                    text(command)
                        .font(CODE_LABEL)
                        .color(p.text_faint)
                        .selectable(true)
                        .selection_color(p.selection),
                );
            if multiline {
                row()
                    .w_full()
                    .justify_center()
                    .child(col().w_full().max_w(680.0).gap(3.0).child(line).child(body))
            } else {
                if !output.is_empty() {
                    line = line
                        .child(text("·").font(SMALL).color(p.text_faint))
                        .child(body);
                }
                row().w_full().justify_center().child(line)
            }
        }
        Some(EntryNotice::Steer) => row().key(key.clone()).w_full().justify_center().child(
            row()
                .max_w(700.0)
                .items_center()
                .gap(6.0)
                .px(4.0)
                .child(text("steered").font(SMALL).color(p.text_faint))
                .child(text("·").font(SMALL).color(p.text_faint))
                .child(inline_text(
                    parse_inline(&entry.text),
                    SMALL_REGULAR,
                    p,
                    p.text_muted,
                )),
        ),
        Some(EntryNotice::ReviewNote) => row().key(key.clone()).w_full().justify_center().child(
            row()
                .max_w(700.0)
                .items_start()
                .gap(7.0)
                .child(
                    text(entry.title.clone().unwrap_or_else(|| "review".to_owned()))
                        .font(SMALL_STRONG)
                        .color(p.accent),
                )
                .child(
                    text(entry.text.clone())
                        .font(SMALL_REGULAR)
                        .color(p.text_muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ),
        Some(EntryNotice::ModelSwitch)
        | Some(EntryNotice::AutoContinue)
        | Some(EntryNotice::PersonalitySwitch)
        | Some(EntryNotice::AsyncDelegation) => {
            row().key(key.clone()).w_full().justify_center().child(
                text(entry.text.clone())
                    .font(SMALL)
                    .color(p.text_muted)
                    .px(8.0)
                    .py(3.0)
                    .radius(700.0)
                    .fill(p.panel_alt)
                    .wrap(),
            )
        }
        None => row().key(key.clone()).w_full().justify_center().child(
            col()
                .max_w(680.0)
                .px(12.0)
                .py(8.0)
                .radius(9.0)
                .fill(p.panel)
                .border(1.0, p.border_soft)
                .child(
                    text(entry.text.clone())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted)
                        .selectable(true)
                        .selection_color(p.selection),
                ),
        ),
    }
}

fn usage_gauge(text: &str) -> bool {
    let bytes = text.as_bytes();
    for index in 0..bytes.len() {
        if bytes[index] != b'[' {
            continue;
        }
        let mut cursor = index + 1;
        let mut cells = 0usize;
        while cursor < bytes.len() && matches!(bytes[cursor], b'|' | b' ') {
            cells += 1;
            cursor += 1;
        }
        if cells == 10 && bytes.get(cursor) == Some(&b']') {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn thought_row(
    key: String,
    action_state_key: String,
    expanded: bool,
    entry: &Entry,
    state: &State,
    p: &Palette,
    reduced_motion: bool,
) -> El {
    let live = entry.streaming;
    let label = thought_label(entry);
    let display = reasoning_display_text(&entry.text);
    let snippet = thought_snippet(&entry.text, live);
    let label_el = if live && !reduced_motion {
        shimmer_tool_title(&format!("{key}-title"), label.clone(), Vec::new(), SMALL, p)
    } else {
        text(label.clone())
            .key(format!("{key}-title"))
            .font(SMALL)
            .color(p.text_muted)
    };
    let mut header = row()
        .key(format!("{key}-toggle"))
        .role("button")
        .label(format!(
            "{label}. {} thought details",
            if expanded { "Hide" } else { "Show" }
        ))
        .expanded(expanded)
        .focusable(true)
        .press_on_return()
        .w_full()
        .items_center()
        .gap(6.0)
        .h(28.0)
        .px(4.0)
        .radius(6.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .on_press(move |s: &mut State| s.toggle_thought(&action_state_key))
        .child(
            icon(&glyphs::CHEVRON_DOWN, 12.0)
                .key(format!("{key}-caret"))
                .color(p.text_faint)
                .icon_rotation(if expanded {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                })
                .motion(Spring::new(0.18, 0.0))
                .a11y_hidden(),
        )
        .child(label_el);
    if !expanded && !snippet.is_empty() {
        header = header.child(
            text(snippet)
                .key(format!("{key}-snippet"))
                .font(SMALL)
                .color(p.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    }
    let mut row_el = col()
        .key(key.clone())
        .w_full()
        .gap(if expanded { 4.0 } else { 0.0 })
        .child(header);
    if !display.trim().is_empty() {
        let content = row()
            .key(format!("{key}-body"))
            .w_full()
            .min_w(0.0)
            .gap(0.0)
            .pl(22.0)
            .pr(8.0)
            .pb(6.0)
            .selection_group(true)
            .freeze_while_selected(true)
            .child(
                el().key(format!("{key}-quote"))
                    .w(2.0)
                    .radius(1.0)
                    .fill(p.border),
            )
            .child(col().grow(1.0).min_w(0.0).pl(10.0).child(thought_markdown(
                &format!("{key}-thought"),
                &display,
                state,
                p,
            )));
        let body = col()
            .key(format!("{key}-body-slot"))
            .w_full()
            .min_w(0.0)
            .child(content)
            .animated_height_auto(expanded, Curve::tween_proportional(0.20, Easing::EASE_OUT));
        row_el = row_el.child(body);
    }
    row_el
}

fn thought_label(entry: &Entry) -> String {
    if entry.streaming {
        return "Thinking".to_owned();
    }
    let Some(seconds) = entry
        .timestamp
        .zip(entry.finished_at)
        .filter(|(start, finish)| finish >= start)
        .map(|(start, finish)| finish - start)
    else {
        return "Thought".to_owned();
    };
    if seconds < 1.0 {
        "Thought briefly".to_owned()
    } else {
        format!("Thought for {}", format_work_duration(seconds))
    }
}

const REASONING_TAGS: [&str; 7] = [
    "think",
    "thinking",
    "reasoning",
    "thought",
    "reasoning_scratchpad",
    "scratchpad",
    "analysis",
];

/// Unwrap provider `<think>`-style tags so the thought body and its snippet show readable text.
fn reasoning_display_text(raw: &str) -> String {
    let text = strip_closed_reasoning_tags(raw);
    let mut lines = Vec::new();
    for line in text.lines() {
        let trimmed_start = line.trim_start();
        let leading = &line[..line.len() - trimmed_start.len()];
        let lower = trimmed_start.to_ascii_lowercase();
        let mut body = trimmed_start;
        for tag in REASONING_TAGS {
            let open = format!("<{tag}>");
            if lower.starts_with(&open) {
                body = &trimmed_start[open.len()..];
                break;
            }
        }
        let trimmed_end = body.trim_end();
        let trailing = &body[trimmed_end.len()..];
        let lower_end = trimmed_end.to_ascii_lowercase();
        let mut body_end = trimmed_end;
        for tag in REASONING_TAGS {
            let close = format!("</{tag}>");
            if lower_end.ends_with(&close) {
                body_end = &trimmed_end[..trimmed_end.len() - close.len()];
                break;
            }
        }
        lines.push(format!("{leading}{body_end}{trailing}"));
    }
    lines.join("\n")
}

fn strip_closed_reasoning_tags(raw: &str) -> String {
    let mut text = raw.to_owned();
    loop {
        let lower = text.to_ascii_lowercase();
        let mut replaced = None;
        for tag in REASONING_TAGS {
            let open = format!("<{tag}>");
            let Some(start) = lower.find(&open) else {
                continue;
            };
            let inner_start = start + open.len();
            let close = format!("</{tag}>");
            let Some(offset) = lower[inner_start..].find(&close) else {
                continue;
            };
            let end = inner_start + offset;
            let mut next = String::with_capacity(text.len() - open.len() - close.len());
            next.push_str(&text[..start]);
            next.push_str(&text[inner_start..end]);
            next.push_str(&text[end + close.len()..]);
            replaced = Some(next);
            break;
        }
        match replaced {
            Some(next) => text = next,
            None => break,
        }
    }
    text
}

fn thought_snippet(text: &str, live: bool) -> String {
    const SNIPPET_MAX_CHARS: usize = 160;
    let display = reasoning_display_text(text);
    let lines: Vec<String> = display
        .lines()
        .map(|line| {
            let line = line.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '#' | '>' | '*' | '-' | '•')
            });
            line.chars()
                .filter(|c| !matches!(c, '*' | '_' | '`'))
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .filter(|line| !line.is_empty())
        .collect();
    let Some(line) = (if live { lines.last() } else { lines.first() }) else {
        return String::new();
    };
    if line.chars().count() > SNIPPET_MAX_CHARS {
        let mut clipped: String = line.chars().take(SNIPPET_MAX_CHARS).collect();
        clipped.push('…');
        clipped
    } else {
        line.clone()
    }
}

fn thought_markdown(prefix: &str, source: &str, state: &State, p: &Palette) -> El {
    let blocks = parse_blocks(source);
    let mut column = col().key(prefix.to_owned()).w_full().min_w(0.0).gap(6.0);
    for (index, block) in blocks.iter().enumerate() {
        let key = format!("{prefix}-b{index}");
        let element = match block {
            Block::Paragraph(markdown) => {
                inline_text(parse_inline(markdown), THOUGHT, p, p.text_muted)
                    .key(format!("{key}-text"))
            }
            Block::Media { path } => media_card(&key, path, state, p),
            Block::Image { alt, url } => markdown_image_card(&key, url, alt, state, p),
            Block::Heading { text, .. } => {
                inline_text(parse_inline(text), THOUGHT_STRONG, p, p.text_muted)
                    .key(format!("{key}-text"))
            }
            Block::Code { lang, code } => code_block(&key, lang, code, p, false),
            Block::ListItem {
                marker,
                indent,
                text: content,
            } => row()
                .key(key)
                .w_full()
                .items_start()
                .gap(6.0)
                .pl(4.0 + *indent as f32)
                .child(
                    text(
                        if marker.chars().next().is_some_and(|c| c.is_ascii_digit())
                            || matches!(marker.as_str(), "☐" | "☑")
                        {
                            marker.clone()
                        } else {
                            "•".to_owned()
                        },
                    )
                    .font(THOUGHT)
                    .color(p.text_faint)
                    .w(18.0),
                )
                .child(col().grow(1.0).min_w(0.0).child(inline_text(
                    parse_inline(content),
                    THOUGHT,
                    p,
                    p.text_muted,
                ))),
            Block::Quote(text) => row()
                .key(key)
                .w_full()
                .gap(0.0)
                .child(el().w(2.0).radius(1.0).fill(p.border))
                .child(col().grow(1.0).min_w(0.0).pl(8.0).child(inline_text(
                    parse_inline(text),
                    TextStyle::new(13.0, 400.0).lh(20.0).italic(),
                    p,
                    p.text_muted,
                ))),
            Block::Table {
                headers,
                alignments,
                rows,
            } => table_view(&key, headers, alignments, rows, p),
            Block::Rule => el()
                .key(key)
                .w_full()
                .h(1.0)
                .fill(p.border_soft)
                .mt(2.0)
                .mb(2.0),
            Block::Preview {
                target,
                label,
                height,
            } => preview_card(&key, target, label, *height, state, p),
            Block::Directive { name, attrs, .. } => directive_card(&key, name, attrs, p),
            Block::Math { expression } => math_block(&key, expression, p),
            Block::Footnote { id, text: body } => row()
                .key(key)
                .w_full()
                .gap(4.0)
                .child(text(format!("[{id}]")).font(THOUGHT).color(p.text_faint))
                .child(inline_text(parse_inline(body), THOUGHT, p, p.text_muted).grow(1.0)),
        };
        column = column.child(element);
    }
    if blocks.is_empty() {
        column = column.child(
            text(source.to_owned())
                .font(THOUGHT)
                .color(p.text_muted)
                .w_full()
                .wrap(),
        );
    }
    column
}

fn branch_confirm_card(label: &str, state: &State, p: &Palette) -> El {
    let pending = state.pending_branch_message.as_ref();
    let scope_count = pending.map(|pending| pending.scope_count).unwrap_or(1);
    let scope_preview = pending
        .map(|pending| pending.scope_preview.as_str())
        .unwrap_or("");
    let title_len = state.branch_title_draft.text.trim().chars().count();
    let mut card = col()
        .key("branch-confirm-card")
        .w_full()
        .max_w(560.0)
        .self_center()
        .gap(6.0)
        .px(10.0)
        .py(9.0)
        .radius(9.0)
        .fill(p.panel_alt)
        .border(1.0, p.border)
        .child(
            text(format!("Branch from this {label}?"))
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.text),
        )
        .child(
            text(format!(
                "Copies {scope_count} message{} through this {label} into a new chat. The original conversation stays unchanged.",
                if scope_count == 1 { "" } else { "s" }
            ))
            .key("branch-scope-summary")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted),
        );
    if !scope_preview.is_empty() {
        card = card.child(
            text(format!("Last copied message: \"{scope_preview}\""))
                .key("branch-scope-preview")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    card = card
        .child(
            text_input(
                &state.branch_title_draft,
                TextStyle::new(13.0, 400.0).lh(18.0),
            )
            .key("branch-title-input")
            .label("Branch title (optional)")
            .placeholder("Leave empty for the gateway default title", p.text_faint)
            .single_line()
            .max_len(200)
            .color(p.text)
            .selection_color(p.selection)
            .w_full()
            .h(30.0)
            .px(8.0)
            .radius(7.0)
            .fill(p.panel)
            .border(1.0, p.border_soft)
            .focus_border(p.accent)
            .on_edit(|s: &mut State| &mut s.branch_title_draft)
            .on_input_change(|s: &mut State, _tx: &mut rune::Tx| {
                if s.error
                    .as_deref()
                    .is_some_and(|error| error.contains("Branch title"))
                {
                    s.error = None;
                }
            }),
        )
        .child(
            text(if title_len > 0 {
                format!("Custom title: {title_len}/200 · gateway receives this title.")
            } else {
                "Title optional — the gateway chooses the default title when empty.".to_owned()
            })
            .key("branch-title-hint")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_faint),
        );
    if let Some(error) = state
        .error
        .as_ref()
        .filter(|error| error.contains("Branch title"))
    {
        card = card.child(
            text(error.clone())
                .key("branch-title-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.danger),
        );
    }
    let context_warning = if state.busy || !state.draft.text.trim().is_empty() {
        "A turn is running or the composer has unsaved text, so confirm to branch the committed transcript."
    } else {
        "Confirm to create the new branch through the selected message."
    };
    card.child(
        text(context_warning.to_owned())
            .key("branch-scope-context")
            .w_full()
            .wrap()
            .font(SMALL_REGULAR)
            .color(p.text_muted),
    )
    .child(
        row()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(5.0)
            .child(
                mini_action_button("branch-confirm-yes", "Branch here", p)
                    .on_press(|s: &mut State| s.confirm_branch_from_message()),
            )
            .child(
                mini_action_button("branch-confirm-no", "Cancel", p)
                    .on_press(|s: &mut State| s.cancel_branch_from_message()),
            ),
    )
    .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.cancel_branch_from_message())
}

fn entry_action_button(key: String, label: &str, p: &Palette) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .h(24.0)
        .px(8.0)
        .items_center()
        .radius(6.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(text(label).font(SMALL).color(p.text_faint))
}

fn render_markdown(prefix: &str, source: &str, state: &State, p: &Palette) -> El {
    render_markdown_view(prefix, source, state, p, false)
}

fn render_markdown_view(
    prefix: &str,
    source: &str,
    state: &State,
    p: &Palette,
    streaming: bool,
) -> El {
    let blocks = if streaming {
        parse_blocks_streaming(source)
    } else {
        parse_blocks(source)
    };
    let fade = streaming.then_some(0.16);
    let mut column = col().w_full().gap(8.0);
    for (index, block) in blocks.iter().enumerate() {
        let key = format!("{prefix}-b{index}");
        let element = match block {
            Block::Paragraph(markdown) if streaming => {
                let mut lines_col = col().w_full().min_w(0.0).gap(0.0);
                for (line_index, line) in markdown.split('\n').enumerate() {
                    let line = line.trim_end();
                    if line.is_empty() {
                        lines_col = lines_col
                            .child(el().key(format!("{key}-line-{line_index}")).w_full().h(6.0));
                        continue;
                    }
                    lines_col = lines_col.child(
                        maybe_reveal(inline_text(parse_inline(line), BODY, p, p.text), fade)
                            .key(format!("{key}-line-{line_index}")),
                    );
                }
                lines_col
            }
            Block::Paragraph(markdown) => {
                maybe_reveal(inline_text(parse_inline(markdown), BODY, p, p.text), fade)
            }
            Block::Media { path } => media_card(&key, path, state, p),
            Block::Image { alt, url } => markdown_image_card(&key, url, alt, state, p),
            Block::Heading { level, text } => {
                let style = match level {
                    1 => H1,
                    2 => H2,
                    3 => H3,
                    _ => TextStyle::new(14.5, 600.0).lh(21.0),
                };
                maybe_reveal(inline_text(parse_inline(text), style, p, p.text), fade)
            }
            Block::Code { lang, code } => code_block(&key, lang, code, p, streaming),
            Block::ListItem {
                marker,
                indent,
                text: content,
            } => row()
                .key(key)
                .w_full()
                .items_start()
                .gap(8.0)
                .pl(8.0 + *indent as f32)
                .child(
                    text(
                        if marker.chars().next().is_some_and(|c| c.is_ascii_digit())
                            || matches!(marker.as_str(), "☐" | "☑")
                        {
                            marker.clone()
                        } else {
                            "•".to_owned()
                        },
                    )
                    .font(BULLET)
                    .color(p.text_muted)
                    .w(24.0),
                )
                .child(col().grow(1.0).min_w(0.0).child(maybe_reveal(
                    inline_text(parse_inline(content), BODY, p, p.text),
                    fade,
                ))),
            Block::Quote(text) => row()
                .key(key)
                .w_full()
                .gap(0.0)
                .child(el().w(3.0).radius(1.5).fill(p.border))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .px(11.0)
                        .py(7.0)
                        .radius(8.0)
                        .fill(p.panel_alt)
                        .child(maybe_reveal(
                            inline_text(
                                parse_inline(text),
                                TextStyle::new(14.0, 400.0).lh(21.5).italic(),
                                p,
                                p.text_muted,
                            ),
                            fade,
                        )),
                ),
            Block::Table {
                headers,
                alignments,
                rows,
            } => table_view(&key, headers, alignments, rows, p),
            Block::Rule => el()
                .key(key)
                .w_full()
                .h(1.0)
                .fill(p.border_soft)
                .mt(3.0)
                .mb(3.0),
            Block::Preview {
                target,
                label,
                height,
            } => preview_card(&key, target, label, *height, state, p),
            Block::Directive { name, attrs, .. } => directive_card(&key, name, attrs, p),
            Block::Math { expression } => math_block(&key, expression, p),
            Block::Footnote { id, text: body } => row()
                .key(key)
                .w_full()
                .gap(4.0)
                .child(text(format!("[{id}]")).font(BODY).color(p.text_faint))
                .child(maybe_reveal(
                    inline_text(parse_inline(body), BODY, p, p.text_muted),
                    fade,
                )),
        };
        column = column.child(element);
    }
    if blocks.is_empty() {
        column = column.child(text("").font(BODY).color(p.text));
    }
    column
}

fn group_safe_inline_text(
    key_prefix: &str,
    inline: Inline,
    style: TextStyle,
    p: &Palette,
    base_color: Color,
) -> El {
    let mut spans: Vec<Span> = inline
        .spans
        .iter()
        .map(|span| {
            let mut run = Span::new(span.start, span.end);
            if span.style.bold {
                run = run.weight((style.weight + 200.0).min(700.0));
            }
            if span.style.italic {
                run = run.italic();
            }
            if span.style.code {
                run = run
                    .mono()
                    .size((style.size - 1.0).max(11.0))
                    .color(p.text)
                    .bg(p.code_bg, 3.0);
            }
            run
        })
        .collect();
    let mention_ranges: Vec<(usize, usize)> = inline
        .mentions
        .iter()
        .map(|mention| (mention.start, mention.end))
        .collect();
    let mut occupied = mention_ranges.clone();
    occupied.extend(inline.links.iter().map(|link| (link.start, link.end)));
    let handle_ranges = group_handle_ranges(&inline.text, &occupied);
    for mention in &inline.mentions {
        spans.push(
            Span::new(mention.start, mention.end)
                .color(p.text)
                .weight((style.weight + 100.0).min(700.0))
                .bg(p.accent_soft, 4.0),
        );
    }
    for (start, end) in &handle_ranges {
        spans.push(
            Span::new(*start, *end)
                .color(p.text)
                .weight((style.weight + 100.0).min(700.0))
                .bg(p.accent_soft, 4.0),
        );
    }
    let mut clickable: Vec<(usize, usize, String)> = Vec::new();
    let mut blocked: Vec<&'static str> = Vec::new();
    for link in &inline.links {
        if mention_ranges
            .iter()
            .any(|(start, end)| *start < link.end && *end > link.start)
        {
            continue;
        }
        if link.start > 0 && inline.text.as_bytes().get(link.start - 1) == Some(&b'!') {
            let message = GroupLinkBlockReason::InlineImage.message();
            if !blocked.contains(&message) {
                blocked.push(message);
            }
            spans.push(Span::new(link.start, link.end).color(p.warning));
            continue;
        }
        match classify_group_link(&link.target) {
            Ok(target) => {
                clickable.push((link.start, link.end, target));
                spans.push(
                    Span::new(link.start, link.end)
                        .color(p.syn_function)
                        .underline(p.syn_function),
                );
            }
            Err(reason) => {
                let message = reason.message();
                if !blocked.contains(&message) {
                    blocked.push(message);
                }
                spans.push(Span::new(link.start, link.end).color(p.warning));
            }
        }
    }
    spans.sort_by_key(|span| span.start);
    let mut body = rich(inline.text, spans)
        .w_full()
        .wrap_anywhere()
        .selectable(true)
        .selection_color(p.selection)
        .font(style)
        .color(base_color);
    for (start, end, target) in clickable {
        body = body.link(
            Link::new(start..end, target.clone())
                .href(target.clone())
                .help(target),
        );
    }
    body = body.on_link(|state: &mut State, url: &str, tx: &mut rune::Tx| {
        state.request_external_link(url);
        tx.instant();
    });
    let mut column = col()
        .key(format!("{key_prefix}-inline"))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(body);
    for (index, message) in blocked.into_iter().enumerate() {
        column = column.child(
            text(format!("Link blocked: {message}"))
                .key(format!("{key_prefix}-blocked-link-{index}"))
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    column
}

fn group_safe_code_block(key: &str, lang: &str, code: &str, p: &Palette) -> El {
    let lang = lang.trim();
    let label = if lang.is_empty() {
        "code".to_owned()
    } else if rich_group_fence(lang) {
        format!("{} · source only", lang.to_ascii_lowercase())
    } else {
        lang.to_ascii_lowercase()
    };
    code_block_view(key, &label, code, p, false)
}

fn group_safe_source_card(key: &str, title: &str, source: &str, p: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(title.to_owned())
                .key(format!("{key}-title"))
                .w_full()
                .wrap()
                .font(CODE_LABEL)
                .color(p.warning),
        )
        .child(
            text(clip(source, 2000))
                .key(format!("{key}-source"))
                .w_full()
                .wrap()
                .selectable(true)
                .selection_color(p.selection)
                .font(CODE)
                .color(p.text_muted),
        )
}

fn group_safe_table(
    key: &str,
    headers: &[String],
    alignments: &[TableAlign],
    rows: &[Vec<String>],
    p: &Palette,
) -> El {
    if headers.is_empty() {
        return el().key(key);
    }
    let columns = headers.len();
    let tracks: Vec<GridTrack> = vec![GridTrack::new(0.0, 4.0); columns];
    let mut grid = col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .fill(p.border_soft)
        .radius(10.0)
        .clip_rounded(10.0)
        .border(1.0, p.border_soft)
        .grid_columns(&tracks);
    let cell = |cell_key: String,
                content: &str,
                align: TableAlign,
                style: TextStyle,
                fill: Color,
                p: &Palette| {
        let inline = group_safe_inline_text(&cell_key, parse_inline(content), style, p, p.text);
        col()
            .key(format!("{cell_key}-cell"))
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(7.0)
            .fill(fill)
            .child(match align {
                TableAlign::Left => inline.align(Align::Start),
                TableAlign::Center => inline.align(Align::Center),
                TableAlign::Right => inline.align(Align::End),
            })
    };
    for (column, header) in headers.iter().enumerate() {
        let align = alignments.get(column).copied().unwrap_or(TableAlign::Left);
        grid = grid.child(cell(
            format!("{key}-r0c{column}"),
            header,
            align,
            TABLE_HEADER,
            p.panel_alt,
            p,
        ));
    }
    for (row_index, row) in rows.iter().enumerate() {
        for column in 0..columns {
            let content = row.get(column).map(String::as_str).unwrap_or("");
            let align = alignments.get(column).copied().unwrap_or(TableAlign::Left);
            grid = grid.child(cell(
                format!("{key}-r{}c{column}", row_index + 1),
                content,
                align,
                TABLE_TEXT,
                p.panel,
                p,
            ));
        }
    }
    grid
}

fn render_group_safe_markdown(prefix: &str, source: &str, p: &Palette) -> El {
    let blocks = parse_blocks(source);
    let mut column = col().key(prefix).w_full().min_w(0.0).gap(8.0);
    for (index, block) in blocks.iter().enumerate() {
        let key = format!("{prefix}-b{index}");
        let element = match block {
            Block::Paragraph(markdown) => {
                group_safe_inline_text(&format!("{key}-p"), parse_inline(markdown), BODY, p, p.text)
            }
            Block::Heading { level, text } => {
                let style = match level {
                    1 => H1,
                    2 => H2,
                    3 => H3,
                    _ => TextStyle::new(14.5, 600.0).lh(21.0),
                };
                group_safe_inline_text(&format!("{key}-h"), parse_inline(text), style, p, p.text)
            }
            Block::Code { lang, code } => group_safe_code_block(&key, lang, code, p),
            Block::ListItem {
                marker,
                indent,
                text: content,
            } => row()
                .key(key.as_str())
                .w_full()
                .items_start()
                .gap(8.0)
                .pl(8.0 + *indent as f32)
                .child(
                    text(
                        if marker.chars().next().is_some_and(|c| c.is_ascii_digit())
                            || matches!(marker.as_str(), "☐" | "☑")
                        {
                            marker.clone()
                        } else {
                            "•".to_owned()
                        },
                    )
                    .font(BULLET)
                    .color(p.text_muted)
                    .w(24.0),
                )
                .child(col().key(format!("{key}-li")).grow(1.0).min_w(0.0).child(
                    group_safe_inline_text(
                        &format!("{key}-li-inline"),
                        parse_inline(content),
                        BODY,
                        p,
                        p.text,
                    ),
                )),
            Block::Quote(text) => row()
                .key(key.as_str())
                .w_full()
                .gap(0.0)
                .child(el().w(3.0).radius(1.5).fill(p.border))
                .child(
                    col()
                        .key(format!("{key}-quote"))
                        .grow(1.0)
                        .min_w(0.0)
                        .px(11.0)
                        .py(7.0)
                        .radius(8.0)
                        .fill(p.panel_alt)
                        .child(group_safe_inline_text(
                            &format!("{key}-quote-inline"),
                            parse_inline(text),
                            TextStyle::new(14.0, 400.0).lh(21.5).italic(),
                            p,
                            p.text_muted,
                        )),
                ),
            Block::Table {
                headers,
                alignments,
                rows,
            } => group_safe_table(&key, headers, alignments, rows, p),
            Block::Rule => el()
                .key(key.as_str())
                .w_full()
                .h(1.0)
                .fill(p.border_soft)
                .mt(3.0)
                .mb(3.0),
            Block::Media { path } => group_safe_source_card(
                &key,
                "MEDIA reference · not loaded in group chats",
                &format!("MEDIA:{path}"),
                p,
            ),
            Block::Image { alt, url } => group_safe_source_card(
                &key,
                "Image · not loaded in group chats",
                &format!("![{alt}]({url})"),
                p,
            ),
            Block::Preview { target, label, .. } => group_safe_source_card(
                &key,
                "Preview · not opened in group chats",
                &format!("[Preview: {label}]({target})"),
                p,
            ),
            Block::Directive { name, source, .. } => group_safe_source_card(
                &key,
                &format!("Directive ::{name} · not executed in group chats"),
                source,
                p,
            ),
            Block::Math { expression } => group_safe_code_block(&key, "math", expression, p),
            Block::Footnote { id, text: body } => row()
                .key(key.as_str())
                .w_full()
                .gap(4.0)
                .child(text(format!("[{id}]")).font(BODY).color(p.text_faint))
                .child(col().grow(1.0).min_w(0.0).child(group_safe_inline_text(
                    &format!("{key}-footnote"),
                    parse_inline(body),
                    BODY,
                    p,
                    p.text_muted,
                ))),
        };
        column = column.child(element);
    }
    if blocks.is_empty() {
        column = column.child(text("").font(BODY).color(p.text));
    }
    column
}

fn preview_card(
    key: &str,
    target: &str,
    label: &str,
    _height: Option<u32>,
    state: &State,
    p: &Palette,
) -> El {
    let decoded = crate::media::normalize_source(target);
    if crate::media::is_image_path(&decoded) {
        return media_card_inner(key, &decoded, Some(label), true, state, p);
    }
    col()
        .key(format!("{key}-preview"))
        .role("group")
        .label(format!("Preview {label}"))
        .w_full()
        .max_w(640.0)
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.tool_bg)
        .border(1.0, p.border_soft)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    text("VIEW")
                        .font(TextStyle::new(9.0, 700.0).lh(12.0))
                        .color(p.text_muted),
                )
                .child(
                    text(label.to_owned())
                        .font(SMALL_STRONG)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(
            text(decoded)
                .w_full()
                .truncate()
                .font(SMALL)
                .color(p.text_faint)
                .selectable(true)
                .selection_color(p.selection),
        )
}

fn directive_card(key: &str, name: &str, attrs: &[(String, String)], p: &Palette) -> El {
    let mut body = col()
        .key(format!("{key}-directive"))
        .role("group")
        .label(format!("Plugin directive {name}"))
        .w_full()
        .max_w(640.0)
        .gap(4.0)
        .px(12.0)
        .py(9.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(name.to_owned())
                .font(TextStyle::new(11.0, 700.0).lh(15.0))
                .color(p.accent),
        );
    if !attrs.is_empty() {
        let summary = attrs
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(" · ");
        body = body.child(
            text(summary)
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .selectable(true)
                .selection_color(p.selection),
        );
    }
    body
}

fn math_block(key: &str, expression: &str, p: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .items_center()
        .px(12.0)
        .py(8.0)
        .radius(8.0)
        .fill(p.code_bg)
        .child(
            text(expression.trim().to_owned())
                .w_full()
                .wrap()
                .font(CODE)
                .color(p.text)
                .selectable(true)
                .selection_color(p.selection),
        )
}

fn maybe_reveal(element: El, fade: Option<f32>) -> El {
    match fade {
        Some(seconds) => element.reveal(seconds),
        None => element,
    }
}

fn table_view(
    key: &str,
    headers: &[String],
    alignments: &[TableAlign],
    rows: &[Vec<String>],
    p: &Palette,
) -> El {
    if headers.is_empty() {
        return el().key(key);
    }
    let columns = headers.len();
    let mut weights = vec![4.0_f32; columns];
    for row in std::iter::once(headers).chain(rows.iter().map(Vec::as_slice)) {
        for (column, cell) in row.iter().take(columns).enumerate() {
            let chars = cell.chars().count().min(40) as f32;
            weights[column] = weights[column].max(chars);
        }
    }
    let tracks: Vec<GridTrack> = weights
        .iter()
        .map(|weight| GridTrack::new(0.0, *weight))
        .collect();
    let mut grid = col()
        .key(key)
        .w_full()
        .gap(1.0)
        .fill(p.border_soft)
        .radius(10.0)
        .clip_rounded(10.0)
        .border(1.0, p.border_soft)
        .grid_columns(&tracks);
    for (column, header) in headers.iter().enumerate() {
        let align = alignments.get(column).copied().unwrap_or(TableAlign::Left);
        grid = grid.child(table_cell(
            format!("{key}-r0c{column}"),
            header,
            align,
            TABLE_HEADER,
            p.panel_alt,
            p,
        ));
    }
    for (row_index, row) in rows.iter().enumerate() {
        for column in 0..columns {
            let content = row.get(column).map(String::as_str).unwrap_or("");
            let align = alignments.get(column).copied().unwrap_or(TableAlign::Left);
            grid = grid.child(table_cell(
                format!("{key}-r{}c{column}", row_index + 1),
                content,
                align,
                TABLE_TEXT,
                p.panel,
                p,
            ));
        }
    }
    grid
}

fn table_cell(
    key: String,
    content: &str,
    align: TableAlign,
    style: TextStyle,
    fill: Color,
    p: &Palette,
) -> El {
    let body = inline_text(parse_inline(content), style, p, p.text).align(match align {
        TableAlign::Left => Align::Start,
        TableAlign::Center => Align::Center,
        TableAlign::Right => Align::End,
    });
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .fill(fill)
        .child(body)
}

fn tool_spinner(key: String, label: String, size: f32, p: &Palette, dark: bool) -> El {
    Spinner::new()
        .size(size)
        .color(p.accent)
        .essential(true)
        .build(&Kit::neutral(dark))
        .key(key)
        .label(label)
}

#[allow(clippy::too_many_arguments)]
fn tool_group(
    widget_key: String,
    toggle_state_key: String,
    open: bool,
    preview: (ToolActionPreview, Option<&Entry>),
    group: ToolGroup,
    entries: &[Entry],
    state: &State,
    p: &Palette,
    dark: bool,
    reduced_motion: bool,
) -> El {
    let (preview_mode, preview_entry) = preview;
    // Running entries are rendered outside the collapsed group body until they finish, so the
    // transient preview only applies to recently completed actions.
    let preview_entry = preview_entry.filter(|entry| entry.status != EntryStatus::Running);
    let active_entries: Vec<&Entry> = if open {
        Vec::new()
    } else {
        entries
            .iter()
            .filter(|entry| {
                entry.status == EntryStatus::Running
                    || (entry.role == EntryRole::Reasoning && entry.streaming)
            })
            .collect()
    };
    let first_id = &entries[0].id;
    let (summary_label, summary_duration) = tool_group_summary(group);
    let summary = match summary_duration.as_deref() {
        Some(duration) => format!("{summary_label} {duration}"),
        None => summary_label.clone(),
    };
    let tool_count = entries
        .iter()
        .filter(|entry| entry.role == EntryRole::Tool)
        .count();
    let thought_count = entries
        .iter()
        .filter(|entry| entry.role == EntryRole::Reasoning)
        .count();
    let count_label = if tool_count > 0 {
        if tool_count == 1 {
            "1 action".to_owned()
        } else {
            format!("{tool_count} actions")
        }
    } else if thought_count == 1 {
        "1 thought".to_owned()
    } else {
        format!("{thought_count} thoughts")
    };
    let inline_preview = (preview_mode == ToolActionPreview::Inline && !open)
        .then(|| preview_entry.map(tool_action_preview_label))
        .flatten();
    let preview_accessibility = inline_preview
        .as_deref()
        .map(|label| format!(" Preview: {label}."))
        .unwrap_or_default();
    let mut toggle = row()
        .key(format!("tool-group-toggle-{first_id}"))
        .role("button")
        .label(format!(
            "{summary}, {count_label}.{preview_accessibility} {}",
            if open {
                "Collapse agent actions"
            } else {
                "Expand agent actions"
            }
        ))
        .expanded(open)
        .focusable(true)
        .press_on_return()
        .items_center()
        .gap(6.0)
        .h(28.0)
        .px(4.0)
        .radius(7.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .on_press(move |s: &mut State| s.toggle_tool_group(&toggle_state_key))
        .child(
            icon(&glyphs::CHEVRON_DOWN, 14.0)
                .color(p.text_muted)
                .icon_rotation(if open {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                })
                .motion(Spring::new(0.22, 0.0))
                .a11y_hidden(),
        );
    if group.running {
        toggle = toggle.child(tool_spinner(
            format!("tool-group-spinner-{first_id}"),
            format!("{summary} — agent working"),
            14.0,
            p,
            dark,
        ));
    }
    let mut summary_el = row().items_center().gap(4.0).child(
        text(summary_label)
            .key(format!("tool-group-summary-label-{first_id}"))
            .font(SMALL_REGULAR)
            .color(p.text_muted),
    );
    if let Some(duration) = summary_duration {
        summary_el = summary_el.child(
            text(duration)
                .key(format!("tool-group-summary-duration-{first_id}"))
                .font(SMALL_STRONG)
                .color(p.text_muted),
        );
    }
    toggle = toggle.child(summary_el);
    if let Some(label) = inline_preview {
        toggle = toggle.child(
            text(format!("· {label}"))
                .key(format!("tool-group-inline-preview-{first_id}"))
                .font(SMALL)
                .color(p.text_faint)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .transition(Transition::opacity()),
        );
    }
    let epoch = state.transcript_epoch();
    let mut body = col()
        .key(format!("tool-group-body-{first_id}"))
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    for (offset, entry) in entries.iter().enumerate() {
        let action_key = format!("{epoch}:{}", entry.id);
        body = body.child(work_entry_row(
            format!("tool-group-row-{}-{offset}", entry.id),
            action_key,
            entry,
            state,
            p,
            dark,
            reduced_motion,
        ));
    }
    let body = body.animated_height_auto(open, Curve::tween_proportional(0.22, Easing::EASE_OUT));
    let mut group = col().key(widget_key).w_full().gap(3.0).child(toggle);
    let preview_row = (preview_mode == ToolActionPreview::Separate)
        .then_some(preview_entry)
        .flatten();
    let has_live_rows = !active_entries.is_empty() || preview_row.is_some();
    let mut live_body = col()
        .key(format!("tool-group-preview-body-{first_id}"))
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    for entry in active_entries {
        let action_key = format!("{epoch}:{}", entry.id);
        live_body = live_body.child(work_entry_row(
            format!("tool-group-active-row-{}", entry.id),
            action_key,
            entry,
            state,
            p,
            dark,
            reduced_motion,
        ));
    }
    if let Some(entry) = preview_row {
        let action_key = format!("{epoch}:{}", entry.id);
        live_body = live_body.child(work_entry_row(
            format!("tool-group-preview-row-{}", entry.id),
            action_key,
            entry,
            state,
            p,
            dark,
            reduced_motion,
        ));
    }
    let live_body = live_body.animated_height_auto(
        !open && has_live_rows,
        Curve::tween_proportional(0.22, Easing::EASE_OUT),
    );
    group = group.child(live_body);
    group.child(body)
}

fn tool_action_preview_label(entry: &Entry) -> String {
    let title = entry
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let detail = entry
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (title, detail) {
        (Some(title), Some(detail)) if title != detail => format!("{title}: {detail}"),
        (Some(title), _) => title.to_owned(),
        (None, Some(detail)) => detail.to_owned(),
        (None, None) => {
            let text = entry.text.trim();
            if text.is_empty() {
                "Action".to_owned()
            } else {
                clip(text, 60)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn work_entry_row(
    key: String,
    action_state_key: String,
    entry: &Entry,
    state: &State,
    p: &Palette,
    dark: bool,
    reduced_motion: bool,
) -> El {
    match entry.role {
        EntryRole::Reasoning => {
            let expanded = state.thought_expanded(&action_state_key);
            thought_row(
                key,
                action_state_key,
                expanded,
                entry,
                state,
                p,
                reduced_motion,
            )
        }
        _ => {
            let expanded = state.tool_action_expanded(&action_state_key);
            tool_row(
                key,
                action_state_key,
                expanded,
                entry,
                state,
                p,
                dark,
                reduced_motion,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn tool_row(
    key: String,
    action_state_key: String,
    expanded: bool,
    entry: &Entry,
    state: &State,
    p: &Palette,
    dark: bool,
    reduced_motion: bool,
) -> El {
    let (dot, status_label, status_color) = match entry.status {
        EntryStatus::Running => (None, "running", p.accent),
        EntryStatus::Done => (Some(p.success), "done", p.text_faint),
        EntryStatus::Failed => (Some(p.danger), "failed", p.danger),
    };
    let content = crate::tool_content::action_content(entry);
    let expandable = content.has_content();
    let title = entry.title.clone().unwrap_or_else(|| "Tool".to_owned());
    let detail = entry.detail.clone().unwrap_or_default();
    let status_indicator = if let Some(dot) = dot {
        el().size(7.0, 7.0).radius(3.5).fill(dot)
    } else {
        tool_spinner(
            format!("{key}-spinner"),
            format!("{title} is running"),
            14.0,
            p,
            dark,
        )
    };
    // Tool titles and details are agent text: backtick spans render as code (HER-283).
    let (title_plain, title_spans) = agent_code_spans(&title);
    let title_el = if entry.status == EntryStatus::Running && !reduced_motion {
        shimmer_tool_title(
            &format!("{key}-title"),
            title_plain,
            title_spans,
            SMALL_STRONG,
            p,
        )
    } else {
        text(title_plain)
            .key(format!("{key}-title"))
            .font(SMALL_STRONG)
            .color(p.text)
            .spans(code_span_runs(&title_spans, SMALL_STRONG, p))
            .truncate()
    };
    // A shell command moves into the expanded output console, leaving just the trigger title
    // above it, as OpenCode's tool row does while open.
    let header_detail = if expanded && content.command.is_some() {
        String::new()
    } else {
        detail.clone()
    };
    let mut header = row()
        .w_full()
        .h(28.0)
        .items_center()
        .gap(7.0)
        .px(4.0)
        .radius(6.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(if expandable {
            icon(&glyphs::CHEVRON_DOWN, 12.0)
                .key(format!("{key}-caret"))
                .color(p.text_faint)
                .icon_rotation(if expanded {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                })
                .motion(Spring::new(0.18, 0.0))
                .a11y_hidden()
        } else {
            el().size(12.0, 12.0)
        })
        .child(status_indicator)
        .child(title_el)
        .child({
            let (detail_plain, detail_spans) = agent_code_spans(&header_detail);
            text(detail_plain)
                .font(SMALL)
                .color(p.text_muted)
                .spans(code_span_runs(&detail_spans, SMALL, p))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
        })
        .child(text(status_label).font(SMALL).color(status_color));
    if expandable {
        header = header
            .key(format!("tool-action-toggle-{}", entry.id))
            .role("button")
            .label(format!(
                "{title}{}{}. {}",
                if detail.trim().is_empty() {
                    String::new()
                } else {
                    format!(" — {detail}")
                },
                if entry.status == EntryStatus::Running {
                    " (running)"
                } else {
                    ""
                },
                if expanded {
                    "Hide action details"
                } else {
                    "Show action details"
                }
            ))
            .expanded(expanded)
            .focusable(true)
            .press_on_return()
            .on_press(move |s: &mut State| s.toggle_tool_action(&action_state_key));
    }
    // The outer row is transparent. Only the expanded output console carries a surface; keep
    // its header-to-console gap collapsed while shut so a zero-height animated body adds none.
    let mut card = col()
        .key(key.clone())
        .w_full()
        .gap(if expandable && expanded { 6.0 } else { 0.0 })
        .child(header);
    if expandable {
        let mut console = col()
            .key(format!("{key}-details-console"))
            .w_full()
            .min_w(0.0)
            .radius(8.0)
            .clip_rounded(8.0)
            .fill(p.code_bg)
            .border(1.0, p.border_soft);
        let has_command = content.command.as_deref().is_some();
        if let Some(command) = content.command.as_deref() {
            let mut command_row = row()
                .w_full()
                .items_start()
                .gap(7.0)
                .child(text("$").font(CODE).color(p.text_faint))
                .child(
                    text(command.to_owned())
                        .font(CODE)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .selectable(true)
                        .selection_color(p.selection),
                );
            if let Some(code) = content.exit_code {
                command_row = command_row.child(exit_code_chip(code, p));
            }
            console = console.child(
                col()
                    .key(format!("{key}-command-section"))
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .fill(p.code_bg)
                    .child(command_row),
            );
        }
        let mut output_children: Vec<El> = Vec::new();
        if let Some(output) = content.output.as_deref() {
            output_children.push(
                text(output.to_owned())
                    .key(format!("{key}-output"))
                    .w_full()
                    .wrap()
                    .font(CODE)
                    .color(p.text_muted)
                    .selectable(true)
                    .selection_color(p.selection),
            );
        }
        if let Some(stderr) = content.stderr.as_deref() {
            output_children.push(
                col()
                    .w_full()
                    .gap(3.0)
                    .child(
                        text("stderr")
                            .font(TextStyle::new(10.0, 700.0).lh(14.0))
                            .color(p.text_faint),
                    )
                    .child(
                        text(stderr.to_owned())
                            .w_full()
                            .wrap()
                            .font(CODE)
                            .color(p.text_muted)
                            .selectable(true)
                            .selection_color(p.selection),
                    ),
            );
        }
        if let Some(source) = content.image_source.as_deref() {
            output_children.push(media_card(&format!("{key}-image"), source, state, p));
        }
        if let Some(analysis) = content.analysis.as_deref() {
            output_children.push(
                row()
                    .w_full()
                    .items_start()
                    .gap(6.0)
                    .child(text("•").font(SMALL).color(p.text_faint))
                    .child(
                        text(format!("Analysis: {analysis}"))
                            .key(format!("{key}-analysis"))
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted)
                            .selectable(true)
                            .selection_color(p.selection),
                    ),
            );
        }
        if let Some(error) = content.error.as_deref() {
            output_children.push(
                text(format!("Error: {error}"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger)
                    .selectable(true)
                    .selection_color(p.selection),
            );
        }
        if let Some(text_body) = content.body.as_deref() {
            output_children.push(
                text(text_body.to_owned())
                    .key(format!("{key}-text-body"))
                    .w_full()
                    .wrap()
                    .font(CODE)
                    .color(p.text_muted)
                    .selectable(true)
                    .selection_color(p.selection),
            );
        }
        if !output_children.is_empty() {
            if has_command {
                console = console.child(
                    el().key(format!("{key}-details-rule"))
                        .w_full()
                        .h(1.0)
                        .fill(p.border_soft),
                );
            }
            let mut output_section = col()
                .key(format!("{key}-output-section"))
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .px(12.0)
                .py(10.0)
                .fill(p.tool_bg);
            for child in output_children {
                output_section = output_section.child(child);
            }
            console = console.child(output_section);
        }
        let body = col()
            .key(format!("{key}-details"))
            .w_full()
            .min_w(0.0)
            .child(console)
            .animated_height_auto(expanded, Curve::tween_proportional(0.20, Easing::EASE_OUT));
        card = card.child(body);
    }
    card.transition(Transition::opacity())
}

/// OpenCode Desktop's `TextShimmer` sweep for an active tool trigger: a muted label with a
/// soft-edged bright copy counter-sliding through a clipped window that sweeps across it.
fn shimmer_tool_title(
    key: &str,
    words: String,
    spans: Vec<crate::markdown::InlineSpan>,
    font: TextStyle,
    p: &Palette,
) -> El {
    let runs = code_span_runs(&spans, font, p);
    const BAND_WIDTH: f32 = 140.0;
    const SPEED: f32 = 145.0;
    const INTENSITY: f32 = 0.85;
    let label_w = rune::text::measure(&words, &[], font, None).0.max(4.0);
    let span = label_w + BAND_WIDTH;
    let period = f64::from((span / SPEED.max(20.0)).max(0.05));
    let soft = BAND_WIDTH / 2.0;
    let x0 = -BAND_WIDTH;
    let x1 = x0 + span;
    let (a, c) = (x0 / BAND_WIDTH, x1 / BAND_WIDTH);
    let spec = |from: f32, to: f32| LoopSpec {
        ..LoopSpec::slide(period, [from, 0.0], [to, 0.0])
            .easing(Easing::LINEAR)
            .fps(rune::AnimRate::DEFAULT_ICON_FPS)
    };
    // Keep the counter-sliding child and its text leaf unkeyed under the keyed mask so Rune
    // treats the pair as a real counter-slide.
    let lit_copy = el()
        .absolute(0.0, 0.0)
        .w(BAND_WIDTH)
        .h_full()
        .transition(Transition::none())
        .instant_changes()
        .looping(spec(-a, -c))
        .child(
            text(words.clone())
                .font(font)
                .color(p.text_muted.mix(p.text, INTENSITY))
                .spans(runs.clone())
                .absolute(0.0, 0.0),
        );
    let sheen = el()
        .key(format!("{key}-sheen"))
        .absolute(0.0, 0.0)
        .w(BAND_WIDTH)
        .h_full()
        .clip_fade_x(soft)
        .transition(Transition::none())
        .instant_changes()
        .looping(spec(a, c))
        .a11y_hidden()
        .child(lit_copy);
    row()
        .key(format!("{key}-shimmer"))
        .shrink()
        .min_w(0.0)
        .child(
            text(words)
                .key(format!("{key}-label"))
                .font(font)
                .color(p.text_muted)
                .spans(runs),
        )
        .child(sheen)
}

fn exit_code_chip(code: i64, p: &Palette) -> El {
    let (fill, border, color) = if code == 0 {
        (p.code_header, p.border_soft, p.success)
    } else {
        (p.danger_bg, p.danger, p.danger)
    };
    row()
        .px(6.0)
        .py(2.0)
        .radius(5.0)
        .fill(fill)
        .border(1.0, border)
        .child(text(format!("exit {code}")).font(CODE_LABEL).color(color))
}

fn tool_group_summary(group: ToolGroup) -> (String, Option<String>) {
    if group.running {
        match group.started_at {
            Some(started) => (
                "Working for".to_owned(),
                Some(format_work_duration(
                    (unix_now_seconds() - started).max(0.0),
                )),
            ),
            None => ("Working…".to_owned(), None),
        }
    } else {
        match group.duration_seconds {
            Some(seconds) => ("Worked for".to_owned(), Some(format_work_duration(seconds))),
            None => ("Worked".to_owned(), None),
        }
    }
}

fn format_work_duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    if total < 60 {
        format!("{total}s")
    } else if total < 3_600 {
        format!("{}m {}s", total / 60, total % 60)
    } else if total < 86_400 {
        format!("{}h {}m", total / 3_600, (total % 3_600) / 60)
    } else {
        format!("{}d {}h", total / 86_400, (total % 86_400) / 3_600)
    }
}

fn file_download_button(key: &str, source: &str, name: &str, p: &Palette) -> El {
    let suggested = name.to_owned();
    let source = source.to_owned();
    row()
        .key(format!("{key}-download"))
        .role("button")
        .label(format!("Download {name}"))
        .focusable(true)
        .press_on_return()
        .h(30.0)
        .px(10.0)
        .items_center()
        .gap(6.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(icon(&DOWNLOAD_ICON, 14.0).color(p.text_muted).a11y_hidden())
        .child(text("Download").font(SMALL_STRONG).color(p.text))
        .on_press(move |_: &mut State, tx: &mut rune::Tx| {
            let options = FileDialogOptions {
                title: "Download file".into(),
                file_name: Some(suggested.clone()),
                confirm_label: Some("Save".into()),
                ..Default::default()
            };
            let source_for_save = source.clone();
            tx.save_file(options, move |s: &mut State, result, tx| match result {
                Ok(Some(path)) => {
                    s.download_media_asset(&source_for_save, &path);
                    tx.instant();
                }
                Ok(None) => {}
                Err(error) => {
                    s.error = Some(format!("Download dialog unavailable: {error}"));
                    tx.instant();
                }
            });
        })
}

const IMAGE_VIEWER_PAD: f32 = 24.0;
const IMAGE_VIEWER_FRAME_PAD: f32 = 4.0;

/// Full-window image lightbox: shows the image at its full natural size when it fits, or scales
/// it down proportionally to fit inside the window. Clicking the scrim, Close, or Escape closes it.
fn image_viewer_overlay(
    viewer: &ImageViewer,
    state: &State,
    p: &Palette,
    window_w: f32,
    window_h: f32,
) -> El {
    let source = media::normalize_source(&viewer.source);
    let matched = viewer.matched.clone();
    let name = media::display_name(&source);
    let max_w = (window_w - 2.0 * IMAGE_VIEWER_PAD - 2.0 * IMAGE_VIEWER_FRAME_PAD).max(1.0);
    let max_h = (window_h - 2.0 * IMAGE_VIEWER_PAD - 2.0 * IMAGE_VIEWER_FRAME_PAD).max(1.0);
    let content = match state.media_entry(&source).map(|entry| &entry.status) {
        Some(MediaStatus::Ready(image)) => {
            let dims = image
                .intrinsic_size()
                .or_else(|| image.size().map(|[w, h]| [w as f32, h as f32]));
            match dims.filter(|[w, h]| *w > 0.0 && *h > 0.0) {
                Some([width, height]) => {
                    let scale = (max_w / width).min(max_h / height).min(1.0);
                    let display_w = (width * scale).max(1.0);
                    let display_h = (height * scale).max(1.0);
                    el().key("image-viewer-picture")
                        .w(display_w)
                        .h(display_h)
                        .radius(10.0)
                        .clip_rounded(10.0)
                        .pixels_fit(image.pixels(), SurfaceFit::Fit)
                        .role("img")
                        .label(format!("Full-size image {name}"))
                        .matched(matched)
                }
                None => media_placeholder("image-viewer", &name, "Decoding image…", p, false),
            }
        }
        Some(MediaStatus::Failed(error)) => media_placeholder(
            "image-viewer",
            &name,
            &format!("Could not load image: {error}"),
            p,
            true,
        ),
        Some(MediaStatus::Loading) | None => {
            media_placeholder("image-viewer", &name, "Loading image…", p, false)
        }
    };
    let scrim = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.86,
    };
    col()
        .key("image-viewer")
        .role("dialog")
        .label(format!("Image preview {name}"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .focusable(true)
        .no_focus_ring()
        .modal(true, State::close_image_viewer)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_image_viewer())
        .child(
            el().key("image-viewer-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(scrim)
                .on_background_press(|s: &mut State, _tx: &mut rune::Tx| {
                    s.close_image_viewer();
                })
                .a11y_hidden(),
        )
        .child(
            col()
                .key("image-viewer-surface")
                .padding(IMAGE_VIEWER_FRAME_PAD)
                .radius(14.0)
                .fill(p.panel)
                .border(1.0, p.border)
                .shadow(
                    24.0,
                    48.0,
                    Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.55,
                    },
                )
                .child(content),
        )
        .child(
            row()
                .key("image-viewer-close")
                .role("button")
                .label("Close image preview")
                .focusable(true)
                .press_on_return()
                .pin(None, Some(16.0), Some(16.0), None)
                .h(32.0)
                .px(12.0)
                .items_center()
                .radius(8.0)
                .fill(p.panel)
                .border(1.0, p.border)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(text("Close").font(SMALL_STRONG).color(p.text))
                .on_press(|s: &mut State, _tx: &mut rune::Tx| {
                    s.close_image_viewer();
                }),
        )
}

/// Full-window Mermaid diagram lightbox: renders the source larger at its natural size and
/// scales proportionally to fit the window, keeping the original diagram card styling.
fn diagram_viewer_overlay(viewer: &DiagramViewer, p: &Palette, window_w: f32, window_h: f32) -> El {
    let dark = p.text.luminance() > p.bg.luminance();
    let max_w =
        (window_w - 2.0 * IMAGE_VIEWER_PAD - 2.0 * IMAGE_VIEWER_FRAME_PAD - 16.0).max(200.0);
    let max_h =
        (window_h - 2.0 * IMAGE_VIEWER_PAD - 2.0 * IMAGE_VIEWER_FRAME_PAD - 16.0).max(160.0);
    let style_for = |width: f32| {
        let mut style = mermaid_style(dark, p);
        style.font = TextStyle::new(15.0, 400.0).lh(20.5);
        style.max_width = width.max(160.0);
        style.min_scale(0.0)
    };
    let content = match rune_mermaid::try_render_drawing(
        &viewer.source,
        &style_for(max_w),
        rune_mermaid::Hover::Edges,
        p.text,
    ) {
        Ok(drawing) => {
            let [w, h] = drawing.size;
            let fit = (max_w / w.max(1.0)).min(max_h / h.max(1.0)).min(1.0);
            let drawing = if fit < 0.999 {
                rune_mermaid::try_render_drawing(
                    &viewer.source,
                    &style_for(w * fit),
                    rune_mermaid::Hover::Edges,
                    p.text,
                )
                .unwrap_or(drawing)
            } else {
                drawing
            };
            col()
                .key("diagram-viewer-diagram")
                .items_center()
                .child(drawing.el)
        }
        Err(error) => col()
            .key("diagram-viewer-error")
            .w_full()
            .gap(8.0)
            .child(
                text(format!("Could not render Mermaid diagram: {error}"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger),
            )
            .child(code_block_view(
                "diagram-viewer-source",
                "mermaid",
                &viewer.source,
                p,
                false,
            )),
    };
    let scrim = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.86,
    };
    col()
        .key("diagram-viewer")
        .role("dialog")
        .label("Mermaid diagram preview")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .focusable(true)
        .no_focus_ring()
        .modal(true, State::close_diagram_viewer)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_diagram_viewer())
        .child(
            el().key("diagram-viewer-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(scrim)
                .on_background_press(|s: &mut State, _tx: &mut rune::Tx| {
                    s.close_diagram_viewer();
                })
                .a11y_hidden(),
        )
        .child(
            col()
                .key("diagram-viewer-surface")
                .padding(IMAGE_VIEWER_FRAME_PAD)
                .radius(14.0)
                .fill(p.panel)
                .border(1.0, p.border)
                .shadow(
                    24.0,
                    48.0,
                    Color {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.55,
                    },
                )
                .child(content),
        )
        .child(
            row()
                .key("diagram-viewer-close")
                .role("button")
                .label("Close diagram preview")
                .focusable(true)
                .press_on_return()
                .pin(None, Some(16.0), Some(16.0), None)
                .h(32.0)
                .px(12.0)
                .items_center()
                .radius(8.0)
                .fill(p.panel)
                .border(1.0, p.border)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .child(text("Close").font(SMALL_STRONG).color(p.text))
                .on_press(|s: &mut State, _tx: &mut rune::Tx| {
                    s.close_diagram_viewer();
                }),
        )
}

fn media_card(key: &str, raw_path: &str, state: &State, p: &Palette) -> El {
    media_card_inner(key, raw_path, None, false, state, p)
}

fn markdown_image_card(key: &str, url: &str, alt: &str, state: &State, p: &Palette) -> El {
    media_card_inner(key, url, Some(alt), true, state, p)
}

fn media_card_inner(
    key: &str,
    raw_path: &str,
    caption: Option<&str>,
    force_image: bool,
    state: &State,
    p: &Palette,
) -> El {
    let source = media::normalize_source(raw_path);
    let file_name = media::display_name(&source);
    let caption = caption
        .map(|text| crate::markdown::parse_inline(text).text)
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    let name = caption.clone().unwrap_or_else(|| file_name.clone());
    if !force_image && !media::is_image_path(&source) {
        if let Some(player) = state.media_players.get(&source) {
            return media_player_card(key, &source, &name, player, p);
        }
        let kind_label = if media::is_audio_path(&source) {
            "AUDIO"
        } else if media::is_video_path(&source) {
            "VIDEO"
        } else {
            "FILE"
        };
        return row()
            .key(format!("{key}-media-file"))
            .role("group")
            .label(format!("{kind_label} {name}"))
            .w_full()
            .max_w(520.0)
            .items_center()
            .gap(10.0)
            .px(12.0)
            .py(10.0)
            .radius(11.0)
            .fill(p.tool_bg)
            .border(1.0, p.border_soft)
            .child(
                row()
                    .size(34.0, 34.0)
                    .center()
                    .radius(8.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border)
                    .child(
                        text(kind_label)
                            .font(TextStyle::new(9.0, 700.0).lh(12.0))
                            .color(p.text_muted),
                    ),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(name.clone())
                            .w_full()
                            .truncate()
                            .font(SMALL_STRONG)
                            .color(p.text)
                            .selectable(true)
                            .selection_color(p.selection),
                    )
                    .child(
                        text(source.clone())
                            .w_full()
                            .truncate()
                            .font(SMALL)
                            .color(p.text_faint)
                            .selectable(true)
                            .selection_color(p.selection),
                    ),
            )
            .child(file_download_button(key, &source, &name, p));
    }

    let status = state.media_entry(&source).map(|entry| &entry.status);
    match status {
        Some(MediaStatus::Ready(image)) => {
            let dims = image
                .intrinsic_size()
                .or_else(|| image.size().map(|[w, h]| [w as f32, h as f32]));
            let Some([width, height]) = dims.filter(|[w, h]| *w > 0.0 && *h > 0.0) else {
                return media_placeholder(key, &name, "Decoding image…", p, false);
            };
            let max_w = 520.0;
            let max_h = 360.0;
            let scale = (max_w / width).min(max_h / height).min(1.0);
            let display_w = (width * scale).max(1.0);
            let display_h = (height * scale).max(1.0);
            let download_name = file_name.clone();
            let download_source = source.clone();
            let open_source = source.clone();
            let open_name = name.clone();
            let matched_id = format!("{key}-img");
            let menu_source = source.clone();
            let menu_matched = matched_id.clone();
            let viewer_open = state
                .image_viewer
                .as_ref()
                .is_some_and(|viewer| viewer.matched == matched_id);
            let open_matched = matched_id.clone();
            let download_button = row()
                .key(format!("{key}-download"))
                .role("button")
                .label(format!("Download {download_name}"))
                .focusable(true)
                .press_on_return()
                .size(32.0, 32.0)
                .center()
                .radius(8.0)
                .fill(p.panel)
                .border(1.0, p.border)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .group_opacity(0.0, 1.0)
                .child(icon(&DOWNLOAD_ICON, 16.0).color(p.text).a11y_hidden())
                .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                    let options = FileDialogOptions {
                        title: "Download image".into(),
                        file_name: Some(download_name.clone()),
                        confirm_label: Some("Save".into()),
                        ..Default::default()
                    };
                    let source_for_save = download_source.clone();
                    tx.save_file(options, move |s: &mut State, result, tx| match result {
                        Ok(Some(path)) => {
                            s.save_media_image(&source_for_save, &path);
                            tx.instant();
                        }
                        Ok(None) => {}
                        Err(error) => {
                            s.error = Some(format!("Download dialog unavailable: {error}"));
                            tx.instant();
                        }
                    });
                });
            col()
                .key(format!("{key}-media-image"))
                .role("group")
                .label(format!("Image {name}"))
                .w_full()
                .items_start()
                .gap(5.0)
                .child(
                    col()
                        .padding(4.0)
                        .radius(14.0)
                        .fill(p.panel_alt)
                        .border(1.0, p.border_soft)
                        .child(
                            col()
                                .key(format!("{key}-frame"))
                                .w(display_w)
                                .h(display_h)
                                .hover_group()
                                .child(if viewer_open {
                                    // Keep the inline slot occupied while the overlay image is open,
                                    // so the transcript layout and scroll position do not shift.
                                    el().key(format!("{key}-img-placeholder"))
                                        .w(display_w)
                                        .h(display_h)
                                        .transition(Transition::none())
                                } else {
                                    el().key(matched_id.clone())
                                        .w(display_w)
                                        .h(display_h)
                                        .radius(10.0)
                                        .clip_rounded(10.0)
                                        .pixels_fit(image.pixels(), SurfaceFit::Fit)
                                        .role("button")
                                        .label(format!("Open image {open_name} full size"))
                                        .focusable(true)
                                        .press_on_return()
                                        .cursor(Cursor::Pointer)
                                        .matched(matched_id)
                                        .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                                            s.open_image_viewer(
                                                open_source.clone(),
                                                open_matched.clone(),
                                            );
                                        })
                                        .on_secondary_press(
                                            move |s: &mut State,
                                                  _press: PointerPress,
                                                  _tx: &mut rune::Tx| {
                                                s.open_image_context_menu(
                                                    menu_source.clone(),
                                                    menu_matched.clone(),
                                                );
                                            },
                                        )
                                })
                                .child(download_button.pin(None, Some(8.0), Some(8.0), None)),
                        ),
                )
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(name)
                                .font(SMALL_STRONG)
                                .color(p.text_muted)
                                .selectable(true)
                                .selection_color(p.selection),
                        )
                        .child(
                            text(format!(
                                "{} × {}",
                                width.round() as i64,
                                height.round() as i64
                            ))
                            .font(SMALL)
                            .color(p.text_faint)
                            .selectable(true)
                            .selection_color(p.selection),
                        ),
                )
        }
        Some(MediaStatus::Loading) | None => {
            media_placeholder(key, &name, "Loading image…", p, false)
        }
        Some(MediaStatus::Failed(error)) => media_placeholder(
            key,
            &name,
            &format!("Could not load image: {error}"),
            p,
            true,
        ),
    }
}

fn media_player_card(
    key: &str,
    source: &str,
    name: &str,
    player: &rune::Player,
    p: &Palette,
) -> El {
    let is_audio = media::is_audio_path(source);
    let playing = player.is_playing();
    let state = player.state();
    let status = match &state {
        rune::PlayerState::Loading => "Loading media…".to_owned(),
        rune::PlayerState::Ready => "Paused".to_owned(),
        rune::PlayerState::Playing => "Playing".to_owned(),
        rune::PlayerState::Ended => "Ended".to_owned(),
        rune::PlayerState::Failed(error) => format!("Playback failed: {error}"),
        _ => String::new(),
    };
    let failed = matches!(state, rune::PlayerState::Failed(_));
    let time_label = match (player.time(), player.duration()) {
        (time, Some(duration)) if duration > 0.0 => {
            format!("{:.1} / {:.1} s", time.max(0.0), duration)
        }
        _ => String::new(),
    };
    let source_for_toggle = source.to_owned();
    let toggle_label = if playing { "Pause" } else { "Play" };
    let mut controls = row()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(9.0)
        .child(
            entry_action_button(format!("{key}-play"), toggle_label, p)
                .focusable(true)
                .role("button")
                .label(format!("{toggle_label} {name}"))
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    s.toggle_media_player(&source_for_toggle);
                    tx.instant();
                }),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name.to_owned())
                        .w_full()
                        .truncate()
                        .font(SMALL_STRONG)
                        .color(p.text)
                        .selectable(true)
                        .selection_color(p.selection),
                )
                .child(
                    text(if time_label.is_empty() {
                        status.clone()
                    } else {
                        format!("{status} · {time_label}")
                    })
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(if failed { p.danger } else { p.text_muted }),
                ),
        );
    let source_for_restart = source.to_owned();
    if matches!(state, rune::PlayerState::Ended) {
        controls = controls.child(
            entry_action_button(format!("{key}-replay"), "Replay", p).on_press(
                move |s: &mut State, tx: &mut rune::Tx| {
                    s.restart_media_player(&source_for_restart);
                    tx.instant();
                },
            ),
        );
    }
    if is_audio {
        col()
            .key(format!("{key}-audio-player"))
            .role("group")
            .label(format!("Audio {name}"))
            .w_full()
            .max_w(520.0)
            .radius(11.0)
            .fill(p.tool_bg)
            .border(1.0, p.border_soft)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(10.0)
                    .px(10.0)
                    .pt(10.0)
                    .child(
                        row()
                            .size(34.0, 34.0)
                            .center()
                            .radius(8.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border)
                            .child(
                                text("AUDIO")
                                    .font(TextStyle::new(9.0, 700.0).lh(12.0))
                                    .color(p.text_muted),
                            ),
                    )
                    .child(
                        text(source.to_owned())
                            .w_full()
                            .truncate()
                            .font(SMALL)
                            .color(p.text_faint)
                            .selectable(true)
                            .selection_color(p.selection),
                    ),
            )
            .child(controls)
    } else {
        let (natural_w, natural_h) = player.natural_size().unwrap_or((16, 9));
        let display_w = 420.0_f32;
        let display_h = if natural_w > 0 && natural_h > 0 {
            (display_w * natural_h as f32 / natural_w as f32).clamp(120.0, 340.0)
        } else {
            236.0
        };
        col()
            .key(format!("{key}-video-player"))
            .role("group")
            .label(format!("Video {name}"))
            .w_full()
            .max_w(520.0)
            .radius(11.0)
            .fill(p.tool_bg)
            .border(1.0, p.border_soft)
            .child(
                el().key(format!("{key}-video-surface"))
                    .w(display_w)
                    .h(display_h)
                    .radius(10.0)
                    .clip_rounded(10.0)
                    .video(player, SurfaceFit::Fit),
            )
            .child(controls)
    }
}

fn media_placeholder(key: &str, name: &str, message: &str, p: &Palette, failed: bool) -> El {
    let fg = if failed { p.danger } else { p.text_muted };
    let bg = if failed { p.danger_bg } else { p.tool_bg };
    let border = if failed { p.danger } else { p.border_soft };
    row()
        .key(format!("{key}-media-placeholder"))
        .w_full()
        .max_w(520.0)
        .items_center()
        .gap(10.0)
        .px(12.0)
        .py(10.0)
        .radius(11.0)
        .fill(bg)
        .border(1.0, border)
        .child(
            row()
                .size(34.0, 34.0)
                .center()
                .radius(8.0)
                .fill(p.panel_alt)
                .child(
                    text("IMG")
                        .font(TextStyle::new(9.0, 700.0).lh(12.0))
                        .color(fg),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(name.to_owned())
                        .w_full()
                        .truncate()
                        .font(SMALL_STRONG)
                        .color(p.text)
                        .selectable(true)
                        .selection_color(p.selection),
                )
                .child(
                    text(message.to_owned())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(fg)
                        .selectable(true)
                        .selection_color(p.selection),
                ),
        )
}

/// Approval texts come from the agent or gateway. Only backtick code spans are styled; the rest
/// is shown exactly as sent, so mentions, URLs and markup never change meaning or become
/// active targets. An unmatched backtick leaves the whole text literal.
/// Agent or gateway text with inline code only: backtick spans render as code; links, HTML and
/// mentions are never created here. Used by approval and clarify cards.
fn agent_inline_text(source: &str, style: TextStyle, p: &Palette, color: Color) -> El {
    let (text, spans) = agent_code_spans(source);
    inline_text(
        Inline {
            text,
            spans,
            links: Vec::new(),
            mentions: Vec::new(),
        },
        style,
        p,
        color,
    )
}

/// The plain text of agent text plus its backtick code spans (HER-283). Backticks are removed
/// from the text; an unmatched backtick leaves the whole source literal, as in approvals.
fn agent_code_spans(source: &str) -> (String, Vec<crate::markdown::InlineSpan>) {
    use crate::markdown::{InlineSpan, InlineStyle};
    let segments: Vec<&str> = source.split('`').collect();
    let balanced = segments.len() % 2 == 1;
    let mut text = String::with_capacity(source.len());
    let mut spans = Vec::new();
    if balanced {
        for (index, segment) in segments.iter().enumerate() {
            let start = text.len();
            text.push_str(segment);
            if index % 2 == 1 && !segment.is_empty() {
                spans.push(InlineSpan {
                    start,
                    end: text.len(),
                    style: InlineStyle {
                        bold: false,
                        italic: false,
                        code: true,
                    },
                });
            }
        }
    } else {
        text.push_str(source);
    }
    (text, spans)
}

/// Styled spans for a plain label built from [`agent_code_spans`].
fn code_span_runs(
    spans: &[crate::markdown::InlineSpan],
    style: TextStyle,
    p: &Palette,
) -> Vec<Span> {
    spans
        .iter()
        .map(|span| {
            let mut run = Span::new(span.start, span.end);
            if span.style.bold {
                run = run.weight((style.weight + 200.0).min(700.0));
            }
            if span.style.italic {
                run = run.italic();
            }
            if span.style.code {
                run = run
                    .mono()
                    .size((style.size - 1.0).max(11.0))
                    .color(p.text)
                    .bg(p.code_bg, 3.0);
            }
            run
        })
        .collect()
}

fn inline_text(inline: Inline, style: TextStyle, p: &Palette, base_color: Color) -> El {
    let mut spans: Vec<Span> = code_span_runs(&inline.spans, style, p);
    let mut links: Vec<InlineLink> = inline.links.clone();
    for mention in &inline.mentions {
        spans.push(
            Span::new(mention.start, mention.end)
                .color(p.text)
                .weight((style.weight + 100.0).min(700.0))
                .bg(p.accent_soft, 4.0),
        );
        let target = match mention.kind.as_str() {
            "url" => Some(mention.id.clone()),
            "session" => Some(format!("#session/{}", mention.id)),
            "file" | "folder" | "image" => Some(mention.id.clone()),
            _ => None,
        };
        if let Some(target) = target
            && !links
                .iter()
                .any(|link| link.start <= mention.start && link.end >= mention.end)
        {
            links.push(InlineLink {
                start: mention.start,
                end: mention.end,
                target,
            });
        }
    }
    for link in &links {
        spans.push(
            Span::new(link.start, link.end)
                .color(p.syn_function)
                .underline(p.syn_function),
        );
    }
    spans.sort_by_key(|span| span.start);
    let mut body = rich(inline.text, spans)
        .w_full()
        .wrap_anywhere()
        .selectable(true)
        .selection_color(p.selection)
        .font(style)
        .color(base_color);
    for link in links {
        body = body.link(
            Link::new(link.start..link.end, link.target.clone())
                .href(link.target.clone())
                .help(link.target),
        );
    }
    body.on_link(|state: &mut State, url: &str, tx: &mut rune::Tx| {
        if let Some(reference) = url.strip_prefix("#session/") {
            open_session_link(state, tx, &crate::markdown::percent_decode(reference));
            return;
        }
        if let Some(target) = url
            .strip_prefix("#media:")
            .map(crate::markdown::percent_decode)
            .or_else(|| {
                url.strip_prefix("#preview/")
                    .or_else(|| url.strip_prefix("#preview:"))
                    .map(crate::markdown::percent_decode)
            })
        {
            open_local_link(state, tx, &target);
            return;
        }
        if is_local_link_target(url) {
            open_local_link(state, tx, url);
            return;
        }
        state.request_external_link(url);
        tx.instant();
    })
}

fn is_local_link_target(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("file:///")
        || lower.starts_with("~/")
        || (lower.starts_with('/') && !lower.starts_with("//"))
    {
        return true;
    }
    let bytes = url.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn expand_local_path(raw: &str) -> String {
    let raw = raw.trim();
    let decoded = if raw.contains('%') {
        crate::markdown::percent_decode(raw)
    } else {
        raw.to_owned()
    };
    let decoded = decoded.strip_prefix("file://").unwrap_or(&decoded);
    if let Some(rest) = decoded.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return std::path::PathBuf::from(home)
            .join(rest)
            .to_string_lossy()
            .into_owned();
    }
    decoded.to_owned()
}

fn open_local_link(state: &mut State, tx: &mut rune::Tx, raw: &str) {
    let path = expand_local_path(raw);
    if let Err(error) = tx.open_path(&path) {
        state.error = Some(format!("Could not open {path}: {error}"));
    }
    tx.instant();
}

fn open_session_link(state: &mut State, tx: &mut rune::Tx, reference: &str) {
    let session_id = reference.rsplit('/').next().unwrap_or(reference).trim();
    if session_id.is_empty() {
        return;
    }
    let exists = state.sessions.iter().any(|row| row.id == session_id)
        || state.selected.as_deref() == Some(session_id);
    if exists {
        state.select_session(session_id);
    } else {
        state.note = Some(format!("Session {reference} is not in this session list."));
    }
    tx.instant();
}

pub(crate) fn mermaid_style(dark: bool, p: &Palette) -> rune_mermaid::DiagramStyle {
    let mut style = rune_mermaid::DiagramStyle::neutral(dark);
    style.text = p.text;
    style.muted = p.text_muted;
    style.surface = p.bg;
    style.surface_border = p.border_soft;
    style.node_fill = p.panel;
    style.node_border = p.border;
    style.line = p.text_muted;
    style.cluster_fill = p.panel_alt;
    style.note_fill = p.panel_alt;
    style.note_border = p.border;
    style.font = TextStyle::new(12.5, 400.0).lh(17.0);
    style.max_width = p.max_diagram_width.clamp(260.0, 920.0);
    style.min_scale(0.0)
}

fn code_block(key: &str, lang: &str, code: &str, p: &Palette, streaming: bool) -> El {
    let code = code.trim_end_matches('\n');
    let label = if lang.trim().is_empty() {
        "code".to_owned()
    } else {
        lang.trim().to_owned()
    };
    if label.eq_ignore_ascii_case("mermaid") {
        let dark = p.text.luminance() > p.bg.luminance();
        let style = mermaid_style(dark, p);
        let rendered = if streaming {
            rune_mermaid::render_streaming(code, &style, rune_mermaid::Hover::Edges, p.text)
        } else {
            rune_mermaid::render(code, &style)
        };
        return match rendered {
            Some(diagram) => {
                let matched = format!("{key}-mermaid-diagram");
                let open_source = code.to_owned();
                let open_matched = matched.clone();
                let menu_source = code.to_owned();
                let menu_matched = matched.clone();
                col().key(key).w_full().min_w(0.0).child(
                    col()
                        .key(matched.clone())
                        .w_full()
                        .min_w(0.0)
                        .role("button")
                        .label("Open Mermaid diagram full size")
                        .focusable(true)
                        .press_on_return()
                        .cursor(Cursor::Pointer)
                        .matched(matched)
                        .on_press(move |s: &mut State, _tx: &mut rune::Tx| {
                            s.open_diagram_viewer(open_source.clone(), open_matched.clone());
                        })
                        .on_secondary_press(
                            move |s: &mut State, _press: PointerPress, _tx: &mut rune::Tx| {
                                s.open_diagram_context_menu(
                                    menu_source.clone(),
                                    menu_matched.clone(),
                                );
                            },
                        )
                        .child(diagram),
                )
            }
            None => {
                let message = match rune_mermaid::try_render(code, &style) {
                    Err(error) => error.to_string(),
                    Ok(_) => "diagram is outside the supported Mermaid subset".to_owned(),
                };
                mermaid_fallback(key, code, &message, p)
            }
        };
    }
    if is_diff_label(&label) && chat_diff_has_changes(code) {
        return chat_diff_block(key, &label, code, p);
    }
    code_block_view(key, &label, code, p, true)
}

/// Fence labels that get the colored diff card (HER-272).
fn is_diff_label(label: &str) -> bool {
    matches!(label.to_ascii_lowercase().as_str(), "diff" | "patch")
}

/// Kind of one line of a chat diff block. `+++`/`---` file headers and `@@` hunks are structure,
/// not changes; a bare `+` or `-` line is an added or removed line.
pub(crate) fn chat_diff_line_kind(line: &str) -> DiffLineKind {
    if line.starts_with("+++") || line.starts_with("---") {
        DiffLineKind::FileHeader
    } else if line.starts_with("@@") {
        DiffLineKind::HunkHeader
    } else if line.starts_with('+') {
        DiffLineKind::Added
    } else if line.starts_with('-') {
        DiffLineKind::Removed
    } else {
        DiffLineKind::Context
    }
}

/// A block gets the colored card only when it has added or removed lines; otherwise it stays plain
/// code (HER-272).
pub(crate) fn chat_diff_has_changes(code: &str) -> bool {
    code.lines().any(|line| {
        matches!(
            chat_diff_line_kind(line),
            DiffLineKind::Added | DiffLineKind::Removed
        )
    })
}

/// Fill and text color of one chat diff line, from the theme's diff colors.
pub(crate) fn chat_diff_line_style(kind: DiffLineKind, p: &Palette) -> (Color, Color) {
    match kind {
        DiffLineKind::FileHeader => (p.code_header, p.accent),
        DiffLineKind::HunkHeader => (p.panel_alt, p.syn_function),
        DiffLineKind::Added => (p.diff_add_bg, p.success),
        DiffLineKind::Removed => (p.diff_del_bg, p.danger),
        DiffLineKind::Context => (p.code_bg, p.text),
        DiffLineKind::Meta => (p.code_bg, p.text_faint),
    }
}

fn chat_diff_block(key: &str, label: &str, code: &str, p: &Palette) -> El {
    let copy_code = code.to_owned();
    let mut lines = col().w_full().min_w(0.0).gap(0.0);
    for (index, line) in code.lines().enumerate() {
        let (fill, color) = chat_diff_line_style(chat_diff_line_kind(line), p);
        let shown = if line.is_empty() { " " } else { line };
        lines = lines.child(
            text(shown.to_owned())
                .key(format!("{key}-line-{index}"))
                .w_full()
                .min_w(0.0)
                .wrap()
                .selectable(true)
                .selection_color(p.selection)
                .px(12.0)
                .py(1.0)
                .fill(fill)
                .font(CODE)
                .color(color),
        );
    }
    col()
        .key(key)
        .w_full()
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(p.code_bg)
        .border(1.0, p.border_soft)
        .child(
            row()
                .w_full()
                .h(30.0)
                .items_center()
                .px(12.0)
                .fill(p.code_header)
                .child(
                    text(label.to_lowercase())
                        .grow(1.0)
                        .min_w(0.0)
                        .font(CODE_LABEL)
                        .color(p.text_faint),
                )
                .child(
                    entry_action_button(format!("{key}-copy"), "Copy", p)
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(&copy_code)),
                ),
        )
        .child(col().w_full().py(4.0).child(lines))
}

fn mermaid_fallback(key: &str, code: &str, error: &str, p: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .gap(4.0)
        .child(
            text(format!(
                "Mermaid diagram could not be rendered: {error}. Showing the source block."
            ))
            .key(format!("{key}-mermaid-fallback"))
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.danger),
        )
        .child(code_block_view(
            &format!("{key}-code"),
            "mermaid",
            code,
            p,
            false,
        ))
}

fn code_block_view(key: &str, label: &str, code: &str, p: &Palette, copy: bool) -> El {
    let syntax = highlight_code(label, code);
    let copy_code = code.to_owned();
    let body: El = if syntax.is_empty() {
        text(code.to_owned())
            .w_full()
            .wrap()
            .selectable(true)
            .selection_color(p.selection)
            .font(CODE)
            .color(p.text)
    } else {
        rich(code.to_owned(), syntax_spans(&syntax, p))
            .w_full()
            .wrap()
            .selectable(true)
            .selection_color(p.selection)
            .font(CODE)
            .color(p.text)
    };
    col()
        .key(key)
        .w_full()
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(p.code_bg)
        .border(1.0, p.border_soft)
        .child({
            let mut header = row()
                .w_full()
                .h(30.0)
                .items_center()
                .px(12.0)
                .fill(p.code_header)
                .child(
                    text(label.to_lowercase())
                        .grow(1.0)
                        .min_w(0.0)
                        .font(CODE_LABEL)
                        .color(p.text_faint),
                );
            if copy {
                header = header.child(
                    entry_action_button(format!("{key}-copy"), "Copy", p)
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(&copy_code)),
                );
            }
            header
        })
        .child(col().w_full().px(12.0).py(10.0).child(body))
}

fn syntax_spans(spans: &[SyntaxSpan], p: &Palette) -> Vec<Span> {
    spans
        .iter()
        .map(|span| {
            let color = match span.class {
                SyntaxClass::Keyword => p.syn_keyword,
                SyntaxClass::String => p.syn_string,
                SyntaxClass::Comment => p.syn_comment,
                SyntaxClass::Number => p.syn_number,
                SyntaxClass::Function => p.syn_function,
                SyntaxClass::Type => p.syn_type,
                SyntaxClass::Property => p.syn_property,
                SyntaxClass::Punctuation => p.syn_punct,
                SyntaxClass::Variable => p.syn_variable,
            };
            let mut run = Span::new(span.start, span.end).color(color);
            if span.class == SyntaxClass::Comment {
                run = run.italic();
            }
            run
        })
        .collect()
}

fn approval_card(pending: &crate::state::PendingApproval, state: &State, p: &Palette) -> El {
    let request = &pending.request;
    let card_kind = request.card_kind();
    let schedule = request.is_schedule_kind();
    let batched = request.is_batched_schedule();
    let title = match card_kind {
        "access" => "FOLDER ACCESS",
        "network" => "WEBSITE ACCESS",
        "schedule" if batched => "SCHEDULE THESE JOBS?",
        "schedule" => "SCHEDULE THIS JOB?",
        "schedule_edit" => "CHANGE THIS JOB?",
        _ => "APPROVAL REQUIRED",
    };
    let mut card = col()
        .key("approval-card")
        .role("alert")
        .w_full()
        .gap(10.0)
        .px(16.0)
        .py(14.0)
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.warning)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(p.warning))
                .child(
                    text(title)
                        .font(TextStyle::new(11.0, 700.0).lh(15.0))
                        .color(p.warning),
                )
                .child(el().grow(1.0))
                .child(
                    text(if request.tool_name.is_empty() {
                        "gateway request"
                    } else {
                        request.tool_name.as_str()
                    })
                    .font(CODE_LABEL)
                    .color(p.text_faint),
                ),
        );

    if schedule {
        let body = request.description.trim();
        if !body.is_empty() {
            card = card.child(
                text(body.to_owned())
                    .w_full()
                    .wrap()
                    .font(BODY_STRONG)
                    .color(p.text),
            );
        }
    } else {
        let subject = request.subject();
        if !subject.is_empty() {
            card = card.child(
                col()
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .radius(9.0)
                    .fill(p.code_bg)
                    .border(1.0, p.border_soft)
                    .child(
                        text(subject.clone())
                            .w_full()
                            .wrap()
                            .selectable(true)
                            .selection_color(p.selection)
                            .font(CODE)
                            .color(p.text),
                    ),
            );
        }
        if !request.description.trim().is_empty() {
            card = card.child(agent_inline_text(
                request.description.trim(),
                BODY,
                p,
                p.text_muted,
            ));
        }
    }
    if !request.risk.trim().is_empty() {
        card = card.child(agent_inline_text(
            &format!("Risk: {}", request.risk.trim()),
            SMALL,
            p,
            p.warning,
        ));
    }
    if !request.why.trim().is_empty() {
        card = card.child(
            agent_inline_text(
                &format!("Why: {}", request.why.trim()),
                SMALL,
                p,
                p.text_muted,
            )
            .key("approval-why"),
        );
    }
    if request.smart_denied {
        card = card.child(
            text("Smart DENY: only a one-time allow or deny is offered.")
                .key("approval-smart-denied")
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.warning),
        );
    }
    if let Some(summary) = request.edit_summary() {
        card = card.child(
            col()
                .key("approval-edit")
                .w_full()
                .px(12.0)
                .py(9.0)
                .radius(9.0)
                .fill(p.code_bg)
                .border(1.0, p.border_soft)
                .child(
                    text(format!("Edit details: {summary}"))
                        .w_full()
                        .wrap()
                        .selectable(true)
                        .selection_color(p.selection)
                        .font(CODE)
                        .color(p.text),
                ),
        );
    }

    let mut kept = 0usize;
    if batched {
        let jobs = request.batched_jobs();
        let total = jobs.len();
        kept = pending.include_indices().len();
        let mut list = col().key("approval-jobs").w_full().gap(6.0);
        for job in jobs {
            let index = job.index;
            let checked = pending.includes_job(index);
            let label = job.label().to_owned();
            let summary = job.summary.trim().to_owned();
            let mut details = col().gap(2.0).grow(1.0).min_w(0.0).child(
                text(format!("{index}. {label}"))
                    .font(SMALL_STRONG)
                    .color(p.text),
            );
            if !summary.is_empty() {
                details = details.child(
                    text(summary)
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                );
            }
            list = list.child(
                row()
                    .key(format!("approval-job-{index}"))
                    .role("checkbox")
                    .label(format!("Include job {index}: {label}"))
                    .focusable(true)
                    .press_on_return()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .px(10.0)
                    .py(7.0)
                    .radius(8.0)
                    .fill(if checked { p.accent_soft } else { p.panel_alt })
                    .border(1.0, if checked { p.accent } else { p.border_soft })
                    .hover_fill(p.hover)
                    .on_press(move |s: &mut State| s.toggle_approval_job(index))
                    .child(
                        text(if checked { "[x]" } else { "[ ]" })
                            .font(CODE_LABEL)
                            .color(if checked { p.accent } else { p.text_faint }),
                    )
                    .child(details),
            );
        }
        card = card.child(list);
        card = card.child(
            text(if kept > 0 {
                format!("{kept} of {total} selected")
            } else {
                "Select at least one job to allow".to_owned()
            })
            .key("approval-jobs-count")
            .font(SMALL)
            .color(if kept > 0 { p.text_muted } else { p.danger }),
        );
    }

    if card_kind == "command" && !request.command.trim().is_empty() {
        let editing = state.approval_command_draft.is_some();
        let toggle_label = if editing {
            "Hide editor"
        } else {
            "Edit command"
        };
        card = card.child(
            row().w_full().child(
                el().key("approval-edit-toggle")
                    .role("button")
                    .label(toggle_label)
                    .focusable(true)
                    .press_on_return()
                    .px(10.0)
                    .py(6.0)
                    .radius(8.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .hover_fill(p.hover)
                    .on_press(|s: &mut State| s.toggle_approval_command_edit())
                    .child(text(toggle_label).font(SMALL_STRONG).color(p.text_muted)),
            ),
        );
        if let Some(draft) = state.approval_command_draft.as_ref() {
            let mut editor = col()
                .key("approval-command-editor")
                .w_full()
                .gap(8.0)
                .px(12.0)
                .py(10.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(
                    text_input(draft, TextStyle::new(13.0, 400.0).lh(18.0).mono())
                        .key("approval-command-input")
                        .label("Edit command")
                        .color(p.text)
                        .selection_color(p.selection)
                        .w_full()
                        .min_h(34.0)
                        .px(9.0)
                        .py(6.0)
                        .radius(8.0)
                        .fill(p.code_bg)
                        .border(1.0, p.border_soft)
                        .focus_border(p.accent)
                        .on_edit(|s: &mut State| {
                            s.approval_command_draft
                                .get_or_insert_with(|| TextEdit::new(""))
                        }),
                )
                .child(
                    text("Local copy only — the gateway still runs the original command. Copy it into the composer to run the edited version.")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            el().key("approval-edit-copy")
                                .role("button")
                                .label("Copy edited command")
                                .focusable(true)
                                .press_on_return()
                                .px(12.0)
                                .py(7.0)
                                .radius(8.0)
                                .fill(p.panel)
                                .border(1.0, p.border)
                                .hover_fill(p.hover)
                                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                                    if let Some(draft) = s.approval_command_draft.as_ref() {
                                        let text = draft.text.clone();
                                        if !text.trim().is_empty() {
                                            tx.copy(text);
                                        }
                                    }
                                })
                                .child(
                                    text("Copy edited command")
                                        .font(SMALL_STRONG)
                                        .color(p.text),
                                ),
                        )
                        .child(
                            el().key("approval-edit-cancel")
                                .role("button")
                                .label("Cancel")
                                .focusable(true)
                                .press_on_return()
                                .px(12.0)
                                .py(7.0)
                                .radius(8.0)
                                .fill(p.panel)
                                .border(1.0, p.border)
                                .hover_fill(p.hover)
                                .on_press(|s: &mut State| s.cancel_approval_command_edit())
                                .child(text("Cancel").font(SMALL_STRONG).color(p.text)),
                        ),
                );
            editor = editor.w_full();
            card = card.child(editor);
        }
    }

    let mut choices = row().w_full().gap(8.0).flex_wrap();
    for choice in request.offered_choices() {
        let (label, kind) = match (schedule, choice.as_str()) {
            (true, "once") => ("Allow", ButtonKind::Primary),
            (true, "session") => ("Allow for this chat", ButtonKind::Secondary),
            (true, "always") => ("Always allow new jobs…", ButtonKind::Secondary),
            (true, "deny") => ("Deny", ButtonKind::Danger),
            (false, "once") => ("Allow once", ButtonKind::Primary),
            (false, "session") => ("Allow for session", ButtonKind::Secondary),
            (false, "always") => ("Always allow", ButtonKind::Secondary),
            (false, "deny") => ("Deny", ButtonKind::Danger),
            (_, other) => (other, ButtonKind::Secondary),
        };
        let blocked = batched && kept == 0 && choice != "deny";
        let fill = if blocked {
            p.panel_alt
        } else {
            match kind {
                ButtonKind::Primary => p.accent,
                ButtonKind::Secondary => p.panel_alt,
                ButtonKind::Danger => p.danger_bg,
            }
        };
        let border = if blocked {
            p.border_soft
        } else {
            match kind {
                ButtonKind::Danger => p.danger,
                ButtonKind::Primary => p.accent,
                ButtonKind::Secondary => p.border,
            }
        };
        let fg = if blocked {
            p.text_faint
        } else {
            match kind {
                ButtonKind::Primary => p.accent_text,
                ButtonKind::Danger => p.danger,
                ButtonKind::Secondary => p.text,
            }
        };
        let response = choice.clone();
        let mut button = el()
            .key(format!("approval-{choice}"))
            .role("button")
            .label(label)
            .focusable(true)
            .press_on_return()
            .px(14.0)
            .py(8.0)
            .radius(9.0)
            .fill(fill)
            .border(1.0, border)
            .on_press(move |s: &mut State| s.respond_approval(&response))
            .child(text(label).font(SMALL_STRONG).color(fg));
        if !blocked {
            button = button.hover_fill(match kind {
                ButtonKind::Primary => p.accent,
                _ => p.hover,
            });
        }
        choices = choices.child(button);
    }
    card.child(choices)
}

/// Agent ▸ Safety ▸ This computer (HER-296): whether this agent may act on this computer, the
/// original's "Remote execution" switch. Off withdraws the computer; On grants it. Not asked yet
/// reads Off, and the agent's first reach asks.
fn agent_device_block(state: &State, profile: &str, p: &Palette) -> El {
    use hermes_protocol::user_device::ConsentMode;
    let mode = state.device.mode_for(profile);
    let on = mode == ConsentMode::On;
    let os = crate::device_execution::os_label();
    let status = match crate::device_execution::shell_label() {
        Some(shell) => format!("{os} · {shell}"),
        None => os.to_owned(),
    };
    let profile_owned = profile.to_owned();
    let mut block = col()
        .key("agent-device-block")
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(2.0)
                        .child(text("This computer").font(SMALL_STRONG).color(p.text))
                        .child(
                            text("Let this agent run commands, edit files and use apps on this computer, through the same command approvals as anywhere else.")
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.text_muted),
                        ),
                )
                .child(
                    row()
                        .key("agent-device-mode")
                        .role("button")
                        .label(format!("Remote execution: {}", if on { "on" } else { "off" }))
                        .checked(on)
                        .focusable(true)
                        .press_on_return()
                        .items_center()
                        .h(28.0)
                        .px(2.0)
                        .radius(7.0)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(p.hover)
                        .press_fill(p.selected)
                        .on_press(move |s: &mut State| s.set_agent_device_mode(&profile_owned, !on))
                        .child(toggle_track(on, p)),
                ),
        )
        .child(
            text(status)
                .key("agent-device-status")
                .font(CODE_LABEL)
                .color(p.text_faint),
        );
    if mode == ConsentMode::Unset {
        block = block.child(
            text("Not asked yet: Hermes asks the first time this agent reaches for this computer.")
                .key("agent-device-not-asked")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    if crate::device_execution::shell_label().is_none() {
        block = block.child(
            text(hermes_protocol::device_exec::GIT_BASH_NEEDED)
                .key("agent-device-warning")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    block
}

/// "Let <agent> on <machine> use this computer?" (HER-296): the card a remote agent's first use of
/// this computer parks in its chat, once per agent. Allow saves On, Don't allow saves Off.
fn device_consent_card(
    index: usize,
    consent: &crate::device_execution::PendingConsent,
    state: &State,
    p: &Palette,
) -> El {
    let machine = if state.device.machine_label.is_empty() {
        "this computer".to_owned()
    } else {
        state.device.machine_label.clone()
    };
    let title = format!("Let {} on {} use this computer?", consent.profile, machine);
    let summary = consent.summary.clone();
    let allow_key = consent.agent_key.clone();
    let deny_key = consent.agent_key.clone();
    let mut card = col()
        .key(format!("device-consent-{index}"))
        .role("alert")
        .w_full()
        .gap(10.0)
        .px(16.0)
        .py(14.0)
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.accent)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(p.accent))
                .child(
                    text(title)
                        .key("device-consent-title")
                        .font(TextStyle::new(11.0, 700.0).lh(15.0))
                        .color(p.accent),
                ),
        );
    if !summary.is_empty() {
        card = card.child(
            text(summary)
                .key("device-consent-summary")
                .w_full()
                .wrap()
                .font(CODE_LABEL)
                .color(p.text),
        );
    }
    card.child(
        text("It can run commands, edit files and use apps here, through your usual command approvals. Don’t allow turns this off for that agent; you can turn it back on from its page.")
            .w_full()
            .wrap()
            .font(SMALL_STRONG)
            .color(p.text_muted),
    )
    .child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(el().grow(1.0))
            .child(
                el().key("device-consent-deny")
                    .role("button")
                    .label("Don’t allow")
                    .focusable(true)
                    .press_on_return()
                    .px(14.0)
                    .py(8.0)
                    .radius(9.0)
                    .hover_fill(p.hover)
                    .on_press(move |s: &mut State| s.answer_device_consent(&deny_key, false))
                    .child(text("Don’t allow").font(SMALL_STRONG).color(p.text)),
            )
            .child(
                el().key("device-consent-allow")
                    .role("button")
                    .label("Allow")
                    .focusable(true)
                    .press_on_return()
                    .px(14.0)
                    .py(8.0)
                    .radius(9.0)
                    .fill(p.accent)
                    .border(1.0, p.accent)
                    .hover_fill(p.accent)
                    .on_press(move |s: &mut State| s.answer_device_consent(&allow_key, true))
                    .child(text("Allow").font(SMALL_STRONG).color(p.accent_text)),
            ),
    )
}

fn clarify_card(pending: &crate::state::PendingClarify, state: &State, p: &Palette) -> El {
    let total = pending.questions.len();
    let mut card = col()
        .key("clarify-card")
        .role("alert")
        .w_full()
        .gap(10.0)
        .px(16.0)
        .py(14.0)
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.accent)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(p.accent))
                .child(
                    text("CLARIFY")
                        .font(TextStyle::new(11.0, 700.0).lh(15.0))
                        .color(p.accent),
                )
                .child(el().grow(1.0))
                .child(
                    text(if total > 1 {
                        format!("{total} questions")
                    } else {
                        "gateway question".to_owned()
                    })
                    .font(CODE_LABEL)
                    .color(p.text_faint),
                ),
        );

    for (index, question) in pending.questions.iter().enumerate() {
        let mut block = col()
            .key(format!("clarify-question-{index}"))
            .w_full()
            .gap(8.0);
        if total > 1 {
            block = block.child(
                text(format!("Question {} of {total}", index + 1))
                    .font(CODE_LABEL)
                    .color(p.text_faint),
            );
        }
        // Agent text: code spans render as code, and backticks never show literally.
        block = block.child(agent_inline_text(
            &question.question,
            BODY_STRONG,
            p,
            p.text,
        ));
        if !question.choices.is_empty() {
            let mut choices = row().w_full().gap(8.0).flex_wrap();
            for (choice_index, choice) in question.choices.iter().enumerate() {
                let selected = pending.is_selected(&question.qid, choice);
                let qid = question.qid.clone();
                let value = choice.clone();
                let label = choice.clone();
                choices = choices.child(
                    el().key(format!("clarify-choice-{index}-{choice_index}"))
                        .role("button")
                        .label(label.clone())
                        .focusable(true)
                        .press_on_return()
                        .px(12.0)
                        .py(7.0)
                        .radius(9.0)
                        .fill(if selected { p.accent } else { p.panel_alt })
                        .border(1.0, if selected { p.accent } else { p.border })
                        .hover_fill(if selected { p.accent } else { p.hover })
                        .on_press(move |s: &mut State| s.clarify_select_choice(&qid, &value))
                        .child(
                            text(if selected {
                                format!("✓ {label}")
                            } else {
                                label
                            })
                            .font(SMALL_STRONG)
                            .color(if selected {
                                p.accent_text
                            } else {
                                p.text
                            }),
                        ),
                );
            }
            block = block.child(choices);
        }
        let draft_key = pending.draft_key(&question.qid);
        let empty = TextEdit::new("");
        let draft = state.clarify_draft(&draft_key).unwrap_or(&empty);
        let edit_key = draft_key.clone();
        block = block.child(
            text_input(draft, TextStyle::new(13.0, 400.0).lh(18.0))
                .key(format!("clarify-input-{index}"))
                .label(format!("Answer for {}", question.question))
                .placeholder(
                    if question.choices.is_empty() {
                        "Type your answer…"
                    } else {
                        "Or type a different answer…"
                    },
                    p.text_faint,
                )
                .color(p.text)
                .selection_color(p.selection)
                .w_full()
                .min_h(34.0)
                .px(9.0)
                .py(6.0)
                .radius(8.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .on_edit(move |s: &mut State| s.clarify_draft_mut(&edit_key)),
        );
        card = card.child(block);
    }

    if let Some(error) = &pending.error {
        card = card.child(
            text(error.clone())
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }

    let actions = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            el().key("clarify-submit")
                .role("button")
                .label("Send answer")
                .focusable(true)
                .press_on_return()
                .px(14.0)
                .py(8.0)
                .radius(9.0)
                .fill(p.accent)
                .border(1.0, p.accent)
                .hover_fill(p.accent)
                .on_press(|s: &mut State| s.submit_clarify())
                .child(text("Send answer").font(SMALL_STRONG).color(p.accent_text)),
        )
        .child(
            el().key("clarify-skip")
                .role("button")
                .label("Skip question")
                .focusable(true)
                .press_on_return()
                .px(14.0)
                .py(8.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border)
                .hover_fill(p.hover)
                .on_press(|s: &mut State| s.skip_clarify())
                .child(text("Skip").font(SMALL_STRONG).color(p.text)),
        );
    card.child(actions)
}

fn server_request_card(
    pending: &crate::state::PendingServerRequest,
    state: &State,
    p: &Palette,
) -> El {
    let card = &pending.card;
    let mut root = col()
        .key("server-request-card")
        .role("alert")
        .w_full()
        .gap(10.0)
        .px(16.0)
        .py(14.0)
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.accent)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(p.accent))
                .child(
                    text(card.title.clone())
                        .font(TextStyle::new(11.0, 700.0).lh(15.0))
                        .color(p.accent),
                )
                .child(el().grow(1.0))
                .child(
                    text(card.method.clone())
                        .key("server-request-method")
                        .font(CODE_LABEL)
                        .color(p.text_faint),
                ),
        )
        .child(
            text(card.prompt.clone())
                .key("server-request-prompt")
                .w_full()
                .wrap()
                .font(BODY_STRONG)
                .color(p.text),
        );
    if let Some(detail) = &card.detail {
        root = root.child(
            text(detail.clone())
                .key("server-request-detail")
                .w_full()
                .wrap()
                .selectable(true)
                .selection_color(p.selection)
                .font(CODE)
                .color(p.text_muted),
        );
    }
    if !card.options.is_empty() {
        let mut options_row = row()
            .key("server-request-options")
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(6.0);
        for (index, option) in card.options.iter().enumerate() {
            let selected = state.server_request_choice.as_deref() == Some(option.id.as_str());
            let option_id = option.id.clone();
            let mut button = el()
                .key(format!("server-request-option-{index}"))
                .role("button")
                .label(format!("{} ({})", option.label, option.id))
                .focusable(!state.server_request_submitting)
                .press_on_return()
                .px(10.0)
                .py(6.0)
                .radius(8.0)
                .fill(if selected { p.accent_soft } else { p.panel_alt })
                .border(1.0, if selected { p.accent } else { p.border_soft })
                .child(
                    text(option.label.clone())
                        .font(SMALL_STRONG)
                        .color(if selected { p.accent } else { p.text }),
                );
            if state.server_request_submitting {
                button = button.disabled(true);
            } else {
                button = button
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.select_server_request_option(&option_id));
            }
            options_row = options_row.child(button);
        }
        root = root.child(options_row);
    }
    root = root.child(
        text_input(
            &state.server_request_draft,
            TextStyle::new(13.0, 400.0).lh(18.0),
        )
        .key("server-request-input")
        .label(card.prompt.clone())
        .placeholder(card.placeholder.clone(), p.text_faint)
        .color(p.text)
        .selection_color(p.selection)
        .w_full()
        .min_h(34.0)
        .px(9.0)
        .py(6.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .disabled(state.server_request_submitting)
        .on_edit(|s: &mut State| &mut s.server_request_draft),
    );
    let submit_label = card.submit_label.clone();
    let cancel_label = card.cancel_label.clone();
    root.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                el().key("server-request-submit")
                    .role("button")
                    .label(submit_label.clone())
                    .focusable(true)
                    .press_on_return()
                    .px(14.0)
                    .py(8.0)
                    .radius(9.0)
                    .fill(p.accent)
                    .border(1.0, p.accent)
                    .hover_fill(p.accent)
                    .disabled(state.server_request_submitting)
                    .on_press(|s: &mut State| s.submit_server_request())
                    .child(text(submit_label).font(SMALL_STRONG).color(p.accent_text)),
            )
            .child(
                el().key("server-request-skip")
                    .role("button")
                    .label(cancel_label.clone())
                    .focusable(true)
                    .press_on_return()
                    .px(14.0)
                    .py(8.0)
                    .radius(9.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border)
                    .hover_fill(p.hover)
                    .disabled(state.server_request_submitting)
                    .on_press(|s: &mut State| s.skip_server_request())
                    .child(text(cancel_label).font(SMALL_STRONG).color(p.text)),
            ),
    )
}

fn attach_button(state: &State, p: &Palette) -> El {
    let enabled =
        !state.busy && state.editing.is_none() && (state.phase == Phase::Ready || state.demo);
    let mut button = row()
        .key("attach-file")
        .role("button")
        .label("Attach files")
        .focusable(enabled)
        .press_on_return()
        .h(28.0)
        .px(9.0)
        .items_center()
        .radius(8.0)
        .fill(Color::TRANSPARENT)
        .border(1.0, Color::TRANSPARENT)
        .child(text("+ Attach").font(SMALL_STRONG).color(if enabled {
            p.text
        } else {
            p.text_faint
        }));
    if enabled {
        button = button.hover_fill(p.hover).press_fill(p.selected).on_press(
            |_: &mut State, tx: &mut rune::Tx| {
                let options = FileDialogOptions {
                    title: "Attach files".into(),
                    ..Default::default()
                };
                tx.open_files(
                    options,
                    |s: &mut State, result, tx: &mut rune::Tx| match result {
                        Ok(Some(paths)) => {
                            s.add_attachment_paths(&paths);
                            tx.instant();
                        }
                        Ok(None) => {}
                        Err(error) => {
                            s.note = Some(format!("File dialog unavailable: {error}"));
                        }
                    },
                );
            },
        );
    } else {
        button = button.disabled(true);
    }
    button
}

fn screenshot_button(state: &State, p: &Palette) -> El {
    let enabled = state.can_take_screenshot();
    let mut button = row()
        .key("attach-screenshot")
        .role("button")
        .label("Take screenshot")
        .focusable(enabled)
        .press_on_return()
        .h(28.0)
        .px(9.0)
        .items_center()
        .radius(8.0)
        .fill(Color::TRANSPARENT)
        .border(1.0, Color::TRANSPARENT)
        .child(text("Screenshot").font(SMALL_STRONG).color(if enabled {
            p.text
        } else {
            p.text_faint
        }));
    if enabled {
        button = button.hover_fill(p.hover).press_fill(p.selected).on_press(
            |s: &mut State, tx: &mut rune::Tx| {
                s.toggle_screenshot_menu();
                tx.instant();
            },
        );
    } else {
        button = button.disabled(true);
    }
    button
}

fn screenshot_action_button(
    key: &str,
    label: &str,
    enabled: bool,
    p: &Palette,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .press_on_return()
        .w_full()
        .h(34.0)
        .px(10.0)
        .items_center()
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(label)
                .font(SMALL_STRONG)
                .color(if enabled { p.text } else { p.text_faint }),
        );
    if enabled {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| on_press(s, tx));
    } else {
        button = button.disabled(true);
    }
    button
}

fn open_screenshot_file_dialog(tx: &mut rune::Tx) {
    let options = FileDialogOptions {
        title: "Choose screenshot image".into(),
        confirm_label: Some("Attach".into()),
        add_to_recent: false,
        ..Default::default()
    }
    .filter("Images", &["png", "jpg", "jpeg", "gif", "webp", "bmp"]);
    tx.open_files(
        options,
        |s: &mut State, result, tx: &mut rune::Tx| match result {
            Ok(Some(paths)) => {
                s.add_screenshot_file_paths(&paths);
                tx.instant();
            }
            Ok(None) => {
                s.screenshot_notice = Some("Image selection cancelled.".to_owned());
                tx.instant();
            }
            Err(error) => {
                s.screenshot_error = Some(format!(
                    "File dialog unavailable: {error}. Choose another image source or paste an image."
                ));
                s.screenshot_offer_file = true;
                tx.instant();
            }
        },
    );
}

fn screenshot_menu(state: &State, p: &Palette) -> El {
    let can = state.can_take_screenshot();
    col()
        .key("screenshot-menu")
        .role("dialog")
        .labelled_by("screenshot-menu-title")
        .w(292.0)
        .padding(10.0)
        .gap(6.0)
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            16.0,
            30.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .anchored("composer-shell", Side::Top, Align::Start, 8.0)
        .on_escape(|s: &mut State, tx: &mut rune::Tx| {
            s.close_screenshot_menu();
            tx.instant();
        })
        .focus_return("attach-screenshot")
        .child(
            text("Screenshot".to_owned())
                .key("screenshot-menu-title")
                .font(SMALL_STRONG)
                .color(p.text),
        )
        .child(
            text("Capture this Hermes window or drag an area. Screenshots stay in memory as a composer attachment until sent or removed.")
                .key("screenshot-menu-hint")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(screenshot_action_button(
            "screenshot-capture-window",
            "Capture window",
            can,
            p,
            |s, tx| s.begin_screenshot_capture(crate::state::ScreenshotMode::Window, tx),
        ))
        .child(screenshot_action_button(
            "screenshot-capture-area",
            "Capture area…",
            can,
            p,
            |s, tx| {
                s.begin_screenshot_area_selection();
                tx.instant();
            },
        ))
        .child(screenshot_action_button(
            "screenshot-menu-choose-file",
            "Choose image file…",
            !state.busy && state.editing.is_none(),
            p,
            |s, tx| {
                s.close_screenshot_menu();
                s.screenshot_error = None;
                s.screenshot_offer_file = false;
                open_screenshot_file_dialog(tx);
                tx.instant();
            },
        ))
        .child(
            row()
                .w_full()
                .justify_end()
                .child(
                    mini_action_button("screenshot-menu-cancel", "Cancel", p).on_press(
                        |s: &mut State, tx: &mut rune::Tx| {
                            s.close_screenshot_menu();
                            tx.instant();
                        },
                    ),
                ),
        )
}

fn screenshot_feedback(state: &State, p: &Palette) -> Option<El> {
    let has_error = state.screenshot_error.is_some();
    let has_busy = state.screenshot_busy && !state.screenshot_capture_pending;
    let has_notice = state.screenshot_notice.is_some();
    if !has_busy && !has_error && !has_notice {
        return None;
    }
    let mut card = col()
        .key("screenshot-feedback")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .px(8.0)
        .py(6.0)
        .radius(9.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft);
    if has_busy {
        card = card.child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(
                    text(state.screenshot_busy_text.clone())
                        .key("screenshot-busy")
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted),
                )
                .child(
                    mini_action_button("screenshot-cancel", "Cancel", p).on_press(
                        |s: &mut State, tx: &mut rune::Tx| {
                            s.cancel_screenshot();
                            tx.instant();
                        },
                    ),
                ),
        );
    }
    if let Some(error) = &state.screenshot_error {
        card = card.child(
            text(error.clone())
                .key("screenshot-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
        if state.screenshot_offer_file {
            card = card.child(
                screenshot_action_button(
                    "screenshot-choose-file",
                    "Choose image file…",
                    !state.busy && state.editing.is_none(),
                    p,
                    |s, tx| {
                        s.screenshot_error = None;
                        s.screenshot_offer_file = false;
                        open_screenshot_file_dialog(tx);
                        tx.instant();
                    },
                )
                .h(30.0),
            );
        }
    }
    if let Some(notice) = &state.screenshot_notice {
        card = card.child(
            text(notice.clone())
                .key("screenshot-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.success),
        );
    }
    Some(card)
}

fn screenshot_area_overlay(state: &State, p: &Palette) -> El {
    let mut overlay = el()
        .key("screenshot-area-overlay")
        .role("dialog")
        .label("Select screenshot area")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.24,
        })
        .hit()
        .on_drag(
            |s: &mut State, drag: &mut Drag, tx: &mut rune::Tx| match drag.phase {
                DragPhase::Down => {
                    s.update_screenshot_area_selection([drag.start_x, drag.start_y, 0.0, 0.0]);
                    tx.instant();
                }
                DragPhase::Move => {
                    let rect = [
                        drag.start_x.min(drag.x),
                        drag.start_y.min(drag.y),
                        (drag.x - drag.start_x).abs(),
                        (drag.y - drag.start_y).abs(),
                    ];
                    s.update_screenshot_area_selection(rect);
                    tx.instant();
                }
                DragPhase::Up if drag.cancelled() => {
                    s.cancel_screenshot_area_selection();
                    tx.instant();
                }
                DragPhase::Up => {
                    let rect = [
                        drag.start_x.min(drag.x),
                        drag.start_y.min(drag.y),
                        (drag.x - drag.start_x).abs(),
                        (drag.y - drag.start_y).abs(),
                    ];
                    s.complete_screenshot_area_selection(rect, tx);
                    tx.instant();
                }
            },
        )
        .on_escape(|s: &mut State, tx: &mut rune::Tx| {
            s.cancel_screenshot_area_selection();
            tx.instant();
        });
    if let Some(rect) = state.screenshot_area_rect {
        overlay = overlay.child(
            el().key("screenshot-area-selection")
                .absolute(rect[0], rect[1])
                .w(rect[2].max(2.0))
                .h(rect[3].max(2.0))
                .border(2.0, p.accent)
                .fill(p.accent_soft),
        );
    }
    overlay.child(
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .items_center()
            .pt(22.0)
            .child(
                row()
                    .key("screenshot-area-hint")
                    .items_center()
                    .gap(10.0)
                    .px(12.0)
                    .py(8.0)
                    .radius(10.0)
                    .fill(p.panel)
                    .border(1.0, p.border)
                    .child(
                        text("Drag to select an area to capture".to_owned())
                            .key("screenshot-area-instruction")
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        mini_action_button("screenshot-area-cancel", "Cancel", p).on_press(
                            |s: &mut State, tx: &mut rune::Tx| {
                                s.cancel_screenshot_area_selection();
                                tx.instant();
                            },
                        ),
                    ),
            ),
    )
}

fn format_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn attachment_chip(attachment: &ComposerAttachment, state: &State, p: &Palette) -> El {
    let preview_key = attachment.preview_key();
    let image_preview = if attachment.kind == AttachmentKind::Image {
        state.media_entry(&preview_key).and_then(|entry| {
            if let MediaStatus::Ready(image) = &entry.status {
                Some(image.clone())
            } else {
                None
            }
        })
    } else {
        None
    };
    let thumb = if let Some(image) = image_preview {
        el().key(format!("attachment-{}-preview", attachment.id))
            .size(30.0, 30.0)
            .radius(7.0)
            .clip_rounded(7.0)
            .pixels_fit(image.pixels(), SurfaceFit::Fill)
            .role("img")
            .label(format!("Attachment preview {}", attachment.name))
    } else {
        row()
            .size(30.0, 30.0)
            .center()
            .radius(7.0)
            .fill(p.panel)
            .border(1.0, p.border_soft)
            .child(
                text(if attachment.kind == AttachmentKind::Image {
                    "IMG"
                } else {
                    "FILE"
                })
                .font(TextStyle::new(9.0, 700.0).lh(12.0))
                .color(p.text_muted),
            )
    };
    let detail = if attachment.loading {
        "Reading…".to_owned()
    } else if let Some(error) = &attachment.error {
        clip(error, 34)
    } else {
        attachment
            .bytes
            .as_ref()
            .map(|bytes| format_bytes(bytes.len()))
            .unwrap_or_default()
    };
    let failed = attachment.error.is_some();
    let id = attachment.id;
    let name = attachment.name.clone();
    row()
        .key(format!("attachment-{id}"))
        .role("group")
        .label(format!("Attachment {name}"))
        .items_center()
        .gap(7.0)
        .h(42.0)
        .pl(5.0)
        .pr(4.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, if failed { p.danger } else { p.border_soft })
        .child(thumb)
        .child(
            col()
                .max_w(170.0)
                .gap(0.0)
                .child(
                    text(clip(&attachment.name, 28))
                        .font(SMALL_STRONG)
                        .color(p.text)
                        .truncate(),
                )
                .child(
                    text(detail)
                        .font(SMALL)
                        .color(if failed { p.danger } else { p.text_faint })
                        .truncate(),
                ),
        )
        .child(
            row()
                .key(format!("attachment-remove-{id}"))
                .role("button")
                .label(format!("Remove {}", attachment.name))
                .focusable(true)
                .press_on_return()
                .size(22.0, 22.0)
                .center()
                .radius(5.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .on_press(move |s: &mut State| s.remove_attachment(id))
                .child(text("×").font(SMALL_STRONG).color(p.text_muted)),
        )
}

/// Project selector above the session list. Hidden when the gateway gave no project tree. The
/// selected project is marked with a dot; an empty project shows a message instead of a blank list.
fn project_filter_section(state: &State, p: &Palette) -> El {
    let choices = state.sidebar_project_choices();
    if choices.is_empty() {
        // Loading and failure are shown, not hidden; an older gateway with no tree stays hidden.
        if state.projects_tree_loading {
            return col()
                .key("project-filter-loading")
                .w_full()
                .px(12.0)
                .pt(6.0)
                .child(text("Loading projects…").font(SMALL).color(p.text_faint));
        }
        if let Some(error) = &state.projects_tree_error {
            return col()
                .key("project-filter-error-section")
                .w_full()
                .px(12.0)
                .pt(6.0)
                .gap(4.0)
                .child(
                    text(error.clone())
                        .key("project-filter-error")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                )
                .child(
                    mini_action_button("project-filter-retry", "Retry", p)
                        .on_press(|s: &mut State| s.retry_projects_tree()),
                );
        }
        return el().key("project-filter-hidden");
    }
    let selected = state.selected_sidebar_project().map(str::to_owned);
    let mut chips = row()
        .key("project-filter")
        .w_full()
        .items_center()
        .gap(6.0)
        .flex_wrap()
        .child(
            mini_action_button(
                "project-filter-all",
                if selected.is_none() { "• All" } else { "All" },
                p,
            )
            .on_press(|s: &mut State| s.select_sidebar_project(None)),
        );
    for (index, choice) in choices.iter().enumerate() {
        let is_selected = selected.as_deref() == Some(choice.id.as_str());
        let label = format!(
            "{}{} · {}",
            if is_selected { "• " } else { "" },
            choice.label,
            choice.sessions
        );
        let id = choice.id.clone();
        chips = chips.child(
            mini_action_button(&format!("project-filter-{index}"), &label, p)
                .on_press(move |s: &mut State| s.select_sidebar_project(Some(&id))),
        );
    }
    let mut section = col().w_full().px(12.0).pt(6.0).gap(6.0).child(chips);
    if state.projects_tree_loading {
        section = section.child(
            text("Refreshing projects…")
                .key("project-filter-loading")
                .w_full()
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    if selected.is_some() && state.visible_sessions().is_empty() {
        section = section.child(
            text("No sessions in this project.")
                .key("project-filter-empty")
                .w_full()
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    section
}

fn mini_action_button(key: &str, label: &str, p: &Palette) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .h(22.0)
        .px(6.0)
        .items_center()
        .radius(5.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(
            text(label)
                .font(TextStyle::new(10.0, 600.0).lh(13.0))
                .color(p.text_muted),
        )
}

fn session_delete_panel(p: &Palette) -> El {
    col()
        .key("session-delete-panel")
        .w_full()
        .gap(5.0)
        .px(9.0)
        .py(8.0)
        .radius(9.0)
        .fill(p.danger_bg)
        .border(1.0, p.danger)
        .child(
            text("Delete this session? This cannot be undone.")
                .font(SMALL)
                .color(p.danger)
                .wrap(),
        )
        .child(
            row()
                .items_center()
                .gap(5.0)
                .child(
                    mini_action_button("session-delete-confirm", "Delete", p)
                        .on_press(|s: &mut State| s.confirm_delete_session()),
                )
                .child(
                    mini_action_button("session-delete-cancel", "Cancel", p)
                        .on_press(|s: &mut State| s.cancel_delete_session()),
                ),
        )
}

fn profile_pill(state: &State, p: &Palette) -> El {
    let label = state.profile_label();
    let enabled = state.phase == Phase::Ready || state.demo;
    let new_chat_enabled = !matches!(state.phase, Phase::SignInRequired | Phase::Connecting);
    let open = state.profile_picker_open;
    let mut plus_text = text("+")
        .key("new-chat-plus")
        .font(TextStyle::new(19.0, 600.0).lh(19.0))
        .color(if new_chat_enabled {
            p.text_muted
        } else {
            p.text_faint
        });
    if new_chat_enabled {
        plus_text = plus_text.group_color(p.accent);
    }
    let mut new_chat = row()
        .key("new-chat")
        .role("button")
        .label("New chat")
        .focusable(new_chat_enabled)
        .press_on_return()
        .size(28.0, 28.0)
        .center()
        .radius(7.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .child(plus_text);
    if new_chat_enabled {
        new_chat = new_chat.hover_group_pointer().on_press(|s: &mut State| {
            s.close_profile_picker();
            s.new_chat();
        });
    } else {
        new_chat = new_chat.disabled(true);
    }
    let mut pill = row()
        .key("profile-pill")
        .role("button")
        .label(format!("Profile {label}. Switch profile or bot"))
        .expanded(open)
        .has_popup(HasPopup::Dialog)
        .controls("profile-picker")
        .focusable(enabled)
        .press_on_return()
        .w_full()
        .items_center()
        .gap(8.0)
        .h(46.0)
        .px(9.0)
        .radius(10.0)
        .fill(if open { p.selected } else { p.panel })
        .border(1.0, if open { p.border } else { p.border_soft })
        .child(agent_avatar_for_name(state, &state.profile, 28.0, p))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(0.0)
                .child(
                    text(clip(&label, 24))
                        .w_full()
                        .truncate()
                        .font(SMALL_STRONG)
                        .color(if enabled { p.text } else { p.text_faint }),
                )
                .child(
                    text(format!(
                        "{} {}",
                        state.profiles.len().max(1),
                        if state.profiles.len() == 1 {
                            "profile"
                        } else {
                            "profiles / bots"
                        }
                    ))
                    .font(SMALL)
                    .color(p.text_faint),
                ),
        )
        .child(new_chat)
        .child(
            row().pl(6.0).child(
                text("▾")
                    .key("profile-picker-caret")
                    .font(SMALL)
                    .color(p.text_muted),
            ),
        );
    if enabled {
        pill = pill
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(|s: &mut State| {
                s.toggle_profile_picker();
            });
    } else {
        pill = pill.disabled(true);
    }
    pill
}

/// Tallest the profile list gets before it scrolls.
const PROFILE_LIST_MAX_H: f32 = 360.0;

fn profile_picker(state: &State, p: &Palette) -> El {
    let mut rows = col().key("profile-list").w_full().gap(3.0);
    if state.profiles.is_empty() {
        rows = rows.child(
            text("No profile roster was reported by this gateway; using the default profile.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .padding(10.0),
        );
    }
    for (index, profile) in state.profiles.iter().enumerate() {
        let selected = profile.name == state.profile;
        let name = profile.name.clone();
        let label = profile_label_for(profile);
        let description = agent_avatar::profile_description(profile);
        let mut detail = String::new();
        if label != profile.name {
            detail.push_str(&profile.name);
        }
        if let (Some(provider), Some(model)) = (&profile.provider, &profile.model) {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(&format!("{provider}/{model}"));
        }
        let mut info = col().grow(1.0).min_w(0.0).gap(1.0).child(
            text(label.clone())
                .font(if selected { SMALL_STRONG } else { BODY })
                .color(p.text)
                .w_full()
                .truncate(),
        );
        if !description.is_empty() {
            info = info.child(
                text(description)
                    .w_full()
                    .truncate()
                    .font(SMALL)
                    .color(p.text_muted),
            );
        }
        if !detail.is_empty() {
            info = info.child(
                text(detail)
                    .w_full()
                    .truncate()
                    .font(SMALL)
                    .color(p.text_faint),
            );
        }
        if let Some(status) = state.profile_connection_status(&profile.name) {
            let color = match status {
                hermes_protocol::ConnectionStatus::Ready => p.success,
                hermes_protocol::ConnectionStatus::Connecting => p.text_muted,
                hermes_protocol::ConnectionStatus::Closed => p.text_faint,
                hermes_protocol::ConnectionStatus::Error => p.danger,
            };
            info = info.child(
                text(crate::state::profile_status_label(status))
                    .key(format!("profile-option-{index}-status"))
                    .w_full()
                    .truncate()
                    .font(SMALL)
                    .color(color),
            );
        }
        let option = row()
            .key(format!("profile-option-{index}"))
            .role("button")
            .label(format!("Switch to profile {label}"))
            .focusable(true)
            .press_on_return()
            .w_full()
            .items_center()
            .gap(8.0)
            .px(9.0)
            .py(8.0)
            .radius(9.0)
            .fill(if selected { p.accent_soft } else { p.panel })
            .border(1.0, if selected { p.accent } else { p.panel })
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State| s.select_profile(&name))
            .child(agent_avatar(state, profile, 32.0, p))
            .child(info)
            .child(if selected {
                text("✓").font(SMALL_STRONG).color(p.accent)
            } else {
                text("").font(SMALL).color(p.text_faint)
            });
        rows = rows.child(option);
    }
    col()
        .key("profile-picker")
        .role("dialog")
        .labelled_by("profile-picker-title")
        .w(320.0)
        .padding(10.0)
        .gap(8.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border)
        .shadow(
            16.0,
            32.0,
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.42,
            },
        )
        .anchored("profile-pill", Side::Bottom, Align::Start, 6.0)
        .modal(true, State::close_profile_picker)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_profile_picker())
        .focus_return("profile-pill")
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text("Profiles & bots")
                        .key("profile-picker-title")
                        .font(TITLE)
                        .color(p.text),
                )
                .child(el().grow(1.0))
                .child(text("Esc").font(SMALL).color(p.text_faint)),
        )
        .child(
            col()
                .key("profile-list-scroll")
                .w_full()
                // Hugs the measured rows (the model line is optional, so rows differ in height);
                // longer lists stop at the cap and scroll (HER-245).
                .max_h(PROFILE_LIST_MAX_H)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .child(rows),
        )
        .child(
            button(
                "manage-agents-button",
                "Manage agents…",
                p,
                ButtonKind::Secondary,
                !state.agent_busy && (state.phase == Phase::Ready || state.demo),
                |s| s.open_agents_panel(),
            )
            .w_full(),
        )
        .child(
            text("Switching profiles reloads sessions, model catalog and media for that bot.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint),
        )
}

fn avatar_scroll_bar(p: &Palette) -> ScrollBarStyle {
    ScrollBarStyle::native(p.text_faint, p.text_muted)
        .inside()
        .always_visible()
        .width(6.0)
        .hover_width(8.0)
        .track_inset(6.0)
        .min_thumb(36.0)
        .track(p.panel_alt)
        .track_hover(p.hover)
}

fn orb_art(
    _state: &State,
    index: u8,
    inverted: bool,
    mask: AgentMask,
    size: f32,
    p: &Palette,
) -> El {
    let pixels = agent_avatar::orb_pixels(mask, index, inverted);
    el().size(size, size)
        .radius(size / 2.0)
        .clip_rounded(size / 2.0)
        .fill(p.panel_alt)
        .pixels_fit(&pixels, SurfaceFit::Fill)
}

fn agent_avatar(state: &State, profile: &ProfileRow, size: f32, p: &Palette) -> El {
    let resolved = agent_avatar::resolve_avatar(profile);
    if resolved.wants_photo
        && let Some(entry) = state.avatar_photos.get(&profile.name)
        && let MediaStatus::Ready(image) = &entry.status
    {
        return el()
            .size(size, size)
            .radius(size / 2.0)
            .clip_rounded(size / 2.0)
            .fill(p.panel_alt)
            .pixels_fit(image.pixels(), SurfaceFit::Fill)
            .border(1.0, p.border);
    }
    orb_art(
        state,
        resolved.index,
        resolved.inverted,
        resolved.mask,
        size,
        p,
    )
    .border(1.0, p.border)
}

fn agent_avatar_for_name(state: &State, name: &str, size: f32, p: &Palette) -> El {
    if let Some(profile) = state.profiles.iter().find(|row| row.name == name) {
        return agent_avatar(state, profile, size, p);
    }
    let index = agent_avatar::default_avatar_index(name);
    let mask = agent_avatar::resolve_agent_mask(name, None);
    orb_art(state, index, false, mask, size, p).border(1.0, p.border)
}

/// Most region buttons the sign-in card shows; the rest stay in the list only.
const CLOUD_REGION_BUTTON_LIMIT: usize = 8;

fn agent_action_button(
    key: &str,
    label: &str,
    enabled: bool,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .press_on_return()
        .h(30.0)
        .px(10.0)
        .center()
        .radius(8.0)
        .fill(if enabled { p.panel_alt } else { p.panel })
        .border(1.0, p.border_soft)
        .child(
            text(label)
                .font(SMALL_STRONG)
                .color(if enabled { p.text } else { p.text_faint }),
        );
    if enabled {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State| on_press(s));
    } else {
        button = button.disabled(true);
    }
    button
}

fn agent_toggle_button(
    key: &str,
    label: &str,
    on: bool,
    enabled: bool,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label)
        .checked(on)
        .focusable(enabled)
        .press_on_return()
        .h(30.0)
        .px(10.0)
        .center()
        .radius(8.0)
        .fill(if on { p.accent_soft } else { p.panel_alt })
        .border(1.0, if on { p.accent } else { p.border_soft })
        .child(text(label).font(SMALL_STRONG).color(if !enabled {
            p.text_faint
        } else if on {
            p.accent
        } else {
            p.text
        }));
    if enabled {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State| on_press(s));
    } else {
        button = button.disabled(true);
    }
    button
}

fn full_page_back_button(
    key: &str,
    enabled: bool,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label("Back to application")
        .focusable(enabled)
        .press_on_return()
        .w_full()
        .items_center()
        .gap(10.0)
        .h(38.0)
        .px(8.0)
        .radius(8.0)
        .fill(Color::TRANSPARENT)
        .child(
            icon(&glyphs::CHEVRON_LEFT, 15.0)
                .color(if enabled { p.text_muted } else { p.text_faint })
                .a11y_hidden(),
        )
        .child(text("Back to application").font(BODY).color(if enabled {
            p.text
        } else {
            p.text_faint
        }));
    if enabled {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State| on_press(s));
    } else {
        button = button.disabled(true);
    }
    button
}

fn full_page_nav_item(
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    selected: bool,
    enabled: bool,
    p: &Palette,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let mut item = row()
        .key(key)
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(enabled)
        .press_on_return()
        .w_full()
        .items_center()
        .gap(10.0)
        .h(38.0)
        .px(10.0)
        .radius(8.0)
        .fill(if selected {
            p.selected
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                p.border
            } else {
                Color::TRANSPARENT
            },
        )
        .child(
            icon(glyph, 15.0)
                .color(if selected {
                    p.text
                } else if enabled {
                    p.text_muted
                } else {
                    p.text_faint
                })
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(if selected { SMALL_STRONG } else { BODY })
                .color(if selected {
                    p.text
                } else if enabled {
                    p.text_muted
                } else {
                    p.text_faint
                }),
        );
    if enabled {
        item = item
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(move |s: &mut State, tx: &mut rune::Tx| on_press(s, tx));
    } else {
        item = item.disabled(true);
    }
    item
}

fn agent_matches_search(profile: &ProfileRow, label: &str, description: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    label.to_lowercase().contains(query)
        || profile.name.to_lowercase().contains(query)
        || profile.description.to_lowercase().contains(query)
        || description.to_lowercase().contains(query)
}

fn groups_method_chip(key: &str, label: &str, p: &Palette) -> El {
    row()
        .key(key)
        .role("status")
        .label(label)
        .items_center()
        .px(8.0)
        .py(5.0)
        .radius(7.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(text(label).font(SMALL).color(p.text))
}

fn groups_panel(state: &State, p: &Palette) -> El {
    if state.selected_group_room.is_some() {
        return group_room_workspace(state, p);
    }
    let status = state.group_capabilities_status();
    let route_text = match state.active_group_capabilities_route() {
        Some(route) => format!(
            "{} · {} · socket generation {}",
            route.profile, route.connection_id, route.socket_generation
        ),
        None => format!("{} · no open connection", state.profile_label()),
    };
    let mut body = col()
        .key("groups-capability-body")
        .w_full()
        .max_w(760.0)
        .gap(10.0)
        .child(text("Group chats".to_owned()).font(PAGE_TITLE).color(p.text))
        .child(
            text("Gateway group chat support".to_owned())
                .font(H2)
                .color(p.text),
        )
        .child(
            text("Rune never falls back to a Desktop-driven group chat. Actions appear only after this route's gateway confirms support.".to_owned())
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    match &status {
        crate::state::GroupCapabilitiesStatus::Checking => {
            body = body.child(
                row()
                    .key("groups-capabilities-checking")
                    .role("status")
                    .w_full()
                    .items_center()
                    .gap(10.0)
                    .px(14.0)
                    .py(14.0)
                    .radius(10.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .child(
                        text("Checking group chat support on this gateway…".to_owned())
                            .font(BODY)
                            .color(p.text_muted),
                    ),
            );
        }
        crate::state::GroupCapabilitiesStatus::Ready(_) => {
            body = body.child(
                text("Gateway group chats are available on this route.".to_owned())
                    .key("groups-capabilities-ready")
                    .role("status")
                    .w_full()
                    .wrap()
                    .font(SMALL_STRONG)
                    .color(p.success),
            );
            let action_defs = [
                (
                    "groups-action-create",
                    "Create group",
                    hermes_protocol::GROUPS_CREATE,
                ),
                (
                    "groups-action-rename",
                    "Rename group",
                    hermes_protocol::GROUPS_RENAME,
                ),
                (
                    "groups-action-disband",
                    "Disband group",
                    hermes_protocol::GROUPS_DISBAND,
                ),
                (
                    "groups-action-retry",
                    "Retry turn",
                    hermes_protocol::GROUPS_RETRY,
                ),
                (
                    "groups-action-discard",
                    "Discard turn",
                    hermes_protocol::GROUPS_DISCARD,
                ),
                (
                    "groups-action-approve",
                    "Allow / Deny approval",
                    hermes_protocol::GROUPS_APPROVE,
                ),
                (
                    "groups-action-stop",
                    "Stop work",
                    hermes_protocol::GROUPS_STOP,
                ),
                (
                    "groups-action-upload",
                    "Upload attachment",
                    hermes_protocol::GROUPS_ATTACHMENT_UPLOAD,
                ),
                (
                    "groups-action-download",
                    "Download attachment",
                    hermes_protocol::GROUPS_ATTACHMENT_DOWNLOAD,
                ),
            ];
            let mut chips = row().w_full().flex_wrap().items_center().gap(6.0);
            let mut shown = 0usize;
            for (key, label, method) in action_defs {
                let offered = if method == hermes_protocol::GROUPS_STOP {
                    state.group_offers_safety_method(method)
                } else {
                    state.group_offers_method(method)
                };
                if offered {
                    chips = chips.child(groups_method_chip(key, label, p));
                    shown += 1;
                }
            }
            if shown == 0 {
                chips = chips.child(
                    text(
                        "This gateway advertises no group actions this client can use.".to_owned(),
                    )
                    .key("groups-actions-none")
                    .font(SMALL)
                    .color(p.text_faint),
                );
            }
            // Attach the generated chips to the actions card by rebuilding the card body.
            let card = col()
                .key("groups-actions-card")
                .w_full()
                .gap(8.0)
                .px(14.0)
                .py(12.0)
                .radius(10.0)
                .fill(p.panel)
                .border(1.0, p.border_soft)
                .child(
                    text("Confirmed actions".to_owned())
                        .font(SMALL_STRONG)
                        .color(p.text_muted),
                )
                .child(chips);
            body = body.child(card);
            let seatable = match state.group_seatable_profiles() {
                None => "Seatable profiles: all profiles on this connection (no gateway filter reported).".to_owned(),
                Some(list) if list.is_empty() => "Seatable profiles: none are currently seatable on this gateway.".to_owned(),
                Some(list) => format!("Seatable profiles: {}", list.join(", ")),
            };
            body = body.child(
                text(seatable)
                    .key("groups-seatable-profiles")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            );
        }
        crate::state::GroupCapabilitiesStatus::Unavailable(failure) => {
            body = body.child(
                col()
                    .key("groups-capabilities-unavailable")
                    .w_full()
                    .gap(8.0)
                    .px(14.0)
                    .py(12.0)
                    .radius(10.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .child(
                        text(failure.message().to_owned())
                            .key("groups-capabilities-error")
                            .role("alert")
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.danger),
                    )
                    .child(agent_action_button(
                        "groups-capabilities-retry",
                        "Retry",
                        true,
                        p,
                        |s| s.refresh_group_capabilities(),
                    )),
            );
        }
    }
    let mut header = row()
        .key("groups-panel-header")
        .w_full()
        .max_w(760.0)
        .items_center()
        .gap(12.0)
        .child(
            full_page_back_button("groups-back-to-app", true, p, |s| s.close_groups_panel())
                .w(220.0),
        )
        .child(el().grow(1.0));
    if !state.demo && state.phase == Phase::Ready {
        header = header.child(agent_action_button(
            "groups-capabilities-refresh",
            "Refresh",
            true,
            p,
            |s| s.refresh_group_capabilities(),
        ));
    }
    let mut panel = col()
        .key("groups-panel")
        .w_full()
        .h_full()
        .fill(p.bg)
        .items_center()
        .gap(12.0)
        .px(24.0)
        .py(20.0)
        .child(header)
        .child(
            text(route_text)
                .key("groups-capabilities-route")
                .max_w(760.0)
                .w_full()
                .truncate()
                .font(SMALL)
                .color(p.text_faint),
        );
    if let Some(notice) = state.group_room_notice.as_ref() {
        panel = panel.child(
            text(notice.clone())
                .key("groups-panel-notice")
                .role("status")
                .max_w(760.0)
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.success),
        );
    }
    panel.child(body)
}

fn group_room_inline_button(
    key: &str,
    label: &str,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .h(24.0)
        .px(8.0)
        .center()
        .radius(6.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .on_press(move |s: &mut State| on_press(s))
        .child(text(label).font(SMALL_STRONG).color(p.text_muted))
}

fn group_room_member_name(member: &GroupRoomMember) -> String {
    if !member.display_name.trim().is_empty() {
        member.display_name.clone()
    } else if !member.handle.trim().is_empty() {
        member.handle.clone()
    } else {
        member.member_id.clone()
    }
}

fn group_room_name_for_id(roster: &[GroupRoomMember], id: &str) -> String {
    roster
        .iter()
        .find(|member| member.member_id == id)
        .map(group_room_member_name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| id.to_owned())
}

fn group_room_message_kind(event: &GroupLogEvent) -> bool {
    matches!(
        event.kind.as_str(),
        "message" | "message.user" | "message.member"
    )
}

fn group_room_scheduled(event: &GroupLogEvent) -> bool {
    event.kind == "message.user"
        && (event.actor.id.starts_with("cron:") || event.actor.id.starts_with("cron-notice:"))
}

fn group_room_author(
    event: &GroupLogEvent,
    roster: &[GroupRoomMember],
) -> (String, Option<String>, bool) {
    let is_message = group_room_message_kind(event);
    let scheduled = group_room_scheduled(event);
    let own = event.kind == "message.user"
        && !scheduled
        && (event.actor.kind == "user" || event.actor.id.is_empty());
    let member_id = if is_message {
        (event.actor.kind == "member" && !event.actor.id.is_empty()).then(|| event.actor.id.clone())
    } else {
        event
            .payload
            .get("member_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    };
    let member = member_id
        .as_deref()
        .and_then(|id| roster.iter().find(|member| member.member_id == id));
    let handle = member
        .map(|member| member.handle.clone())
        .filter(|handle| !handle.trim().is_empty());
    let author = if own {
        "You".to_owned()
    } else if scheduled {
        if !event.actor.display_name.trim().is_empty() {
            event.actor.display_name.clone()
        } else {
            "Scheduled".to_owned()
        }
    } else if is_message && !event.actor.display_name.trim().is_empty() {
        event.actor.display_name.clone()
    } else if let Some(member) = member {
        group_room_member_name(member)
    } else if is_message && !event.actor.id.trim().is_empty() {
        event.actor.id.clone()
    } else {
        member_id.unwrap_or_default()
    };
    (author, handle, scheduled)
}

fn group_room_format_elapsed(seconds: f64) -> String {
    let seconds = seconds.max(0.0).floor() as u64;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m{:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h{:02}m", seconds / 3_600, (seconds % 3_600) / 60)
    }
}

fn group_room_status_text(status: &GroupMemberStatus, now: f64) -> String {
    match status {
        GroupMemberStatus::Idle => "idle".to_owned(),
        GroupMemberStatus::Queued => "queued".to_owned(),
        GroupMemberStatus::Working { .. } => match hermes_protocol::group_busy_at(status, now) {
            Some(busy) if busy.stalled => format!(
                "stalled {}",
                group_room_format_elapsed(busy.quiet_s.unwrap_or(0.0))
            ),
            Some(busy) => {
                let mut parts = vec!["working".to_owned()];
                if let Some(tool) = busy.tool.filter(|tool| !tool.trim().is_empty()) {
                    parts.push(tool);
                }
                if let Some(elapsed) = busy.elapsed_s {
                    parts.push(group_room_format_elapsed(elapsed));
                }
                parts.join(" · ")
            }
            None => "working".to_owned(),
        },
        GroupMemberStatus::Passed => "passed".to_owned(),
        GroupMemberStatus::Replied => "replied".to_owned(),
        GroupMemberStatus::Cancelled => "cancelled".to_owned(),
        GroupMemberStatus::Unavailable => "unavailable".to_owned(),
        GroupMemberStatus::Failed { reason, detail } => {
            let reason = reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .or_else(|| {
                    detail.as_deref().and_then(|detail| {
                        detail.lines().map(str::trim).find(|line| !line.is_empty())
                    })
                });
            match reason {
                Some(reason) => format!("failed · {reason}"),
                None => "failed".to_owned(),
            }
        }
    }
}

fn group_room_cycle_label(cycle: &GroupRoomCycle) -> String {
    match cycle {
        GroupRoomCycle::Working {
            round, max_rounds, ..
        } => match max_rounds {
            Some(max) => format!("Round {round} of {max}"),
            None => format!("Round {round}"),
        },
        GroupRoomCycle::Bounded => "Work limit reached".to_owned(),
        GroupRoomCycle::MessageCap => "Message limit reached".to_owned(),
        GroupRoomCycle::Settled => "Discussion settled".to_owned(),
        GroupRoomCycle::Stopped => "Stopped".to_owned(),
        GroupRoomCycle::StopRequested => "Stop requested".to_owned(),
    }
}

fn group_room_activity_row(key: String, text_value: String, p: &Palette) -> El {
    row()
        .key(key)
        .w_full()
        .justify_center()
        .py(2.0)
        .child(text(text_value).wrap().font(SMALL).color(p.text_faint))
}

fn group_pending_kind_label(action: &GroupPendingAction) -> &'static str {
    match action.kind {
        GroupPendingActionKind::Retry => "Retry turn",
        GroupPendingActionKind::Discard => "Indeterminate turn",
        GroupPendingActionKind::Approval => "Approval required",
        GroupPendingActionKind::Unknown => "Pending action",
    }
}

fn group_room_pending_section(
    state: &State,
    roster: &[GroupRoomMember],
    actions: &[GroupPendingAction],
    p: &Palette,
) -> El {
    let mut section = col()
        .key("group-room-pending")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .px(10.0)
        .py(8.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(format!(
                "Needs attention · {} pending action{}",
                actions.len(),
                if actions.len() == 1 { "" } else { "s" }
            ))
            .key("group-room-pending-heading")
            .font(SMALL_STRONG)
            .color(p.text),
        );
    for (index, action) in actions.iter().take(30).enumerate() {
        let name = group_room_name_for_id(roster, &action.member_id);
        let initial = name
            .chars()
            .next()
            .and_then(|ch| ch.to_uppercase().next())
            .unwrap_or('B')
            .to_string();
        let controls = state.group_pending_action_controls(action);
        let busy = state.group_pending_action_busy(action);
        let kind_label = group_pending_kind_label(action);
        let mut card = col()
            .key(format!("group-pending-action-{index}"))
            .w_full()
            .min_w(0.0)
            .gap(5.0)
            .px(9.0)
            .py(8.0)
            .radius(8.0)
            .fill(p.panel)
            .border(
                1.0,
                if action.kind == GroupPendingActionKind::Approval {
                    p.warning
                } else {
                    p.border_soft
                },
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .child(
                        el().size(26.0, 26.0)
                            .radius(13.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft)
                            .center()
                            .child(text(initial).font(SMALL_STRONG).color(p.text_muted)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(name)
                                    .key(format!("group-pending-name-{index}"))
                                    .w_full()
                                    .truncate()
                                    .font(SMALL_STRONG)
                                    .color(p.text),
                            )
                            .child(
                                text(format!(
                                    "{} · task {} · gen {}",
                                    clip(&action.member_id, 48),
                                    clip(&action.task_id, 64),
                                    action.execution_generation
                                ))
                                .key(format!("group-pending-meta-{index}"))
                                .w_full()
                                .truncate()
                                .font(CODE_LABEL)
                                .color(p.text_faint),
                            ),
                    )
                    .child(
                        text(kind_label.to_owned())
                            .key(format!("group-pending-kind-{index}"))
                            .font(CODE_LABEL)
                            .color(if action.kind == GroupPendingActionKind::Approval {
                                p.warning
                            } else {
                                p.accent
                            }),
                    ),
            );
        if action.kind == GroupPendingActionKind::Approval {
            if let Some(preview) = action.approval.as_ref() {
                if let Some(command) = preview
                    .command
                    .as_deref()
                    .map(str::trim)
                    .filter(|command| !command.is_empty())
                {
                    card = card.child(
                        text(format!("Command: {}", clip(command, 600)))
                            .key(format!("group-pending-command-{index}"))
                            .w_full()
                            .wrap()
                            .selectable(true)
                            .selection_color(p.selection)
                            .font(CODE)
                            .color(p.text),
                    );
                }
                if let Some(description) = preview
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|description| !description.is_empty())
                {
                    card = card.child(
                        text(format!("Description: {}", clip(description, 600)))
                            .key(format!("group-pending-description-{index}"))
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted),
                    );
                }
                if hermes_protocol::group_approval_choices(action).is_empty() {
                    card = card.child(
                        text("The gateway offered no approval choices.".to_owned())
                            .key(format!("group-pending-no-choices-{index}"))
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.text_faint),
                    );
                }
            } else {
                card = card.child(
                    text("No checkable approval details were reported.".to_owned())
                        .key(format!("group-pending-no-details-{index}"))
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                );
            }
        }
        let mut buttons = row().w_full().flex_wrap().items_center().gap(6.0);
        let mut any_button = false;
        if controls.retry {
            let action = action.clone();
            buttons = buttons.child(agent_action_button(
                &format!("group-pending-retry-{index}"),
                "Retry",
                !busy,
                p,
                move |s| s.retry_group_pending(&action),
            ));
            any_button = true;
        }
        if controls.discard {
            let action = action.clone();
            buttons = buttons.child(agent_action_button(
                &format!("group-pending-discard-{index}"),
                "Discard…",
                !busy,
                p,
                move |s| s.request_discard_group_pending(&action),
            ));
            any_button = true;
        }
        if controls.approve_once {
            let action = action.clone();
            buttons = buttons.child(agent_action_button(
                &format!("group-pending-approve-once-{index}"),
                "Allow once",
                !busy,
                p,
                move |s| s.approve_group_pending(&action, GroupApprovalChoice::Once),
            ));
            any_button = true;
        }
        if controls.deny {
            let action = action.clone();
            buttons = buttons.child(agent_action_button(
                &format!("group-pending-deny-{index}"),
                "Deny",
                !busy,
                p,
                move |s| s.approve_group_pending(&action, GroupApprovalChoice::Deny),
            ));
            any_button = true;
        }
        if controls.refresh_approval || action.kind == GroupPendingActionKind::Unknown {
            buttons = buttons.child(agent_action_button(
                &format!("group-pending-refresh-{index}"),
                "Refresh",
                !busy,
                p,
                |s| s.refresh_group_room_feed_after_change(),
            ));
            any_button = true;
        }
        if any_button {
            card = card.child(buttons);
        }
        if busy {
            card = card.child(
                text("Sending action…".to_owned())
                    .key(format!("group-pending-busy-{index}"))
                    .role("status")
                    .font(SMALL)
                    .color(p.accent),
            );
        }
        if state.discard_confirmation_for(action) {
            card = card.child(
                col()
                    .key("group-discard-confirm-card")
                    .w_full()
                    .min_w(0.0)
                    .gap(5.0)
                    .px(8.0)
                    .py(7.0)
                    .radius(8.0)
                    .fill(p.danger_bg)
                    .border(1.0, p.danger)
                    .child(
                        text("Discard this indeterminate turn? Side effects already made cannot be undone."
                            .to_owned())
                        .key("group-discard-confirm-text")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                    )
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .gap(6.0)
                            .child(agent_action_button(
                                "group-discard-confirm",
                                "Discard turn",
                                !busy,
                                p,
                                |s| s.confirm_group_discard(),
                            ))
                            .child(agent_action_button(
                                "group-discard-cancel",
                                "Cancel",
                                !busy,
                                p,
                                |s| s.cancel_group_discard(),
                            )),
                    ),
            );
        }
        section = section.child(card);
    }
    if let Some(error) = state.group_pending_error.as_ref() {
        section = section.child(
            text(error.clone())
                .key("group-pending-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(notice) = state.group_pending_notice.as_ref() {
        section = section.child(
            text(notice.clone())
                .key("group-pending-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    section
}

fn group_room_workspace(state: &State, p: &Palette) -> El {
    let binding = state
        .selected_group_room
        .clone()
        .expect("selected group room");
    let feed = state.active_group_room_feed();
    let room = feed
        .as_ref()
        .and_then(|feed| feed.room().cloned())
        .or_else(|| state.selected_group_room_room());
    let room_name = room
        .as_ref()
        .map(|room| room.name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| binding.room_id.clone());
    let roster = state.group_room_roster();
    let current_members = room
        .as_ref()
        .map(|room| room.members.clone())
        .unwrap_or_default();
    let statuses = state.group_room_member_statuses();
    let driver = feed.as_ref().and_then(|feed| feed.driver_status().cloned());
    let pending_actions = driver
        .as_ref()
        .map(|driver| driver.pending_actions.clone())
        .unwrap_or_default();
    let cycle = state.group_room_cycle();
    let attention = state.group_room_attention();
    let handoffs = state.group_room_handoffs();
    let now = unix_now_seconds();

    let title_col = col()
        .key("group-room-selection")
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(room_name.clone())
                .key("group-room-title")
                .w_full()
                .truncate()
                .font(H2)
                .color(p.text),
        )
        .child(
            text(format!(
                "{} · {} · {}",
                binding.profile, binding.connection_id, binding.room_id
            ))
            .key("group-room-binding")
            .w_full()
            .truncate()
            .font(SMALL)
            .color(p.text_muted),
        );

    let mut header_actions = row().items_center().gap(6.0);
    if state.group_stop_visible() {
        header_actions = header_actions.child(agent_action_button(
            "group-room-action-stop",
            if state.group_stop_busy() {
                "Stopping…"
            } else {
                "Stop"
            },
            state.group_stop_can_request(),
            p,
            |s| s.request_group_stop(),
        ));
    }
    if state.group_room_continue_discussion().is_some() {
        header_actions = header_actions.child(agent_action_button(
            "group-room-action-continue",
            if state.group_continue_busy {
                "Continuing…"
            } else {
                "Continue"
            },
            !state.group_continue_busy,
            p,
            |s| s.continue_group_room_discussion(),
        ));
    }
    if state.group_offers_method(hermes_protocol::GROUPS_RENAME) {
        header_actions = header_actions.child(agent_action_button(
            "group-room-action-rename",
            "Rename",
            state.can_open_group_rename_dialog(),
            p,
            |s| {
                s.open_group_rename_dialog();
            },
        ));
    }
    if state.group_offers_method(hermes_protocol::GROUPS_MEMBERS_UPDATE) {
        header_actions = header_actions.child(agent_action_button(
            "group-room-action-members",
            "Members",
            state.can_open_group_members_dialog(),
            p,
            |s| {
                s.open_group_members_dialog();
            },
        ));
    }
    if state.group_offers_method(hermes_protocol::GROUPS_CONTEXT) {
        header_actions = header_actions.child(agent_action_button(
            "group-room-action-settings",
            "Settings",
            state.can_open_group_settings_dialog(),
            p,
            |s| {
                s.open_group_settings_dialog();
            },
        ));
    }
    if state.group_offers_method(hermes_protocol::GROUPS_DISBAND) {
        header_actions = header_actions.child(agent_action_button(
            "group-room-action-disband",
            "Dissolve",
            state.can_open_group_disband_dialog(),
            p,
            |s| {
                s.open_group_disband_dialog();
            },
        ));
    }

    let header = row()
        .key("group-room-header")
        .w_full()
        .items_center()
        .gap(10.0)
        .pb(8.0)
        .child(group_room_inline_button(
            "group-room-back",
            "Back",
            p,
            |s| s.close_group_room_workspace(),
        ))
        .child(title_col)
        .child(header_actions);

    let mut top = col().key("group-room-top").w_full().gap(6.0).child(header);
    let mut chips = row()
        .key("group-room-members")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0);
    for member in &current_members {
        let status = statuses
            .get(&member.member_id)
            .cloned()
            .unwrap_or(GroupMemberStatus::Idle);
        let status_text = group_room_status_text(&status, now);
        let name = group_room_member_name(member);
        let initial = name
            .chars()
            .next()
            .and_then(|ch| ch.to_uppercase().next())
            .unwrap_or('B')
            .to_string();
        let chip = row()
            .key(format!("group-member-{}", member.member_id))
            .role("status")
            .label(format!("{name}: {status_text}"))
            .items_center()
            .gap(5.0)
            .px(8.0)
            .py(4.0)
            .radius(14.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft)
            .child(
                el().size(20.0, 20.0)
                    .radius(10.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .center()
                    .child(text(initial).font(CODE_LABEL).color(p.text_muted)),
            )
            .child(text(name).font(SMALL_STRONG).color(p.text))
            .child(
                text(status_text)
                    .key(format!("group-member-{}-status", member.member_id))
                    .font(SMALL)
                    .color(if matches!(status, GroupMemberStatus::Failed { .. }) {
                        p.danger
                    } else if matches!(status, GroupMemberStatus::Working { .. }) {
                        p.accent
                    } else {
                        p.text_muted
                    }),
            );
        chips = chips.child(chip);
    }
    top = top.child(chips);
    if !attention.is_empty() {
        top = top.child(
            text(attention.join(" · "))
                .key("group-room-attention")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.warning),
        );
    }
    if feed.as_ref().is_some_and(|feed| feed.snapshot.is_some()) && driver.is_none() {
        top = top.child(
            text("Group chat driver is unavailable on this gateway.".to_owned())
                .key("group-room-driver-unavailable")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    if let Some(notice) = state.group_room_membership_history_only_notice() {
        top = top.child(
            text(notice.to_owned())
                .key("group-room-membership-history-only")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }
    if state.group_room_disbanded() {
        top = top.child(
            text("This group chat was disbanded.".to_owned())
                .key("group-room-disbanded")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL_STRONG)
                .color(p.warning),
        );
    }
    if let Some(notice) = state.group_room_notice.as_ref() {
        top = top.child(
            text(notice.clone())
                .key("group-room-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    if let Some(error) = state.group_download_error.as_ref() {
        top = top.child(
            text(error.clone())
                .key("group-download-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(notice) = state.group_download_notice.as_ref() {
        top = top.child(
            text(notice.clone())
                .key("group-download-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    if state.group_offers_method(hermes_protocol::GROUPS_MEMBERS_UPDATE)
        && let Some(reason) = state.group_members_blocked_reason()
    {
        top = top.child(
            text(reason)
                .key("group-room-members-blocked")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    if let Some(cycle) = cycle.as_ref() {
        top = top.child(
            text(group_room_cycle_label(cycle))
                .key("group-room-cycle")
                .role("status")
                .font(SMALL_STRONG)
                .color(p.text_muted),
        );
    }
    if state.group_stop_busy() {
        top = top.child(
            text("Stopping…".to_owned())
                .key("group-stop-busy")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.accent),
        );
    }
    if let Some(error) = state.group_stop_error().map(str::to_owned) {
        top = top.child(
            text(error)
                .key("group-stop-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(cancelled) = state.group_stop_cancelled() {
        top = top.child(
            text(format!(
                "Stop requested · {cancelled} task{} cancelled.",
                if cancelled == 1 { "" } else { "s" }
            ))
            .key("group-stop-result")
            .role("status")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted),
        );
    }
    if state.group_continue_busy {
        top = top.child(
            text("Continuing discussion…".to_owned())
                .key("group-continue-busy")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.accent),
        );
    }
    if let Some(error) = state.group_continue_error.as_ref() {
        top = top.child(
            text(error.clone())
                .key("group-continue-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(notice) = state.group_continue_notice.as_ref() {
        top = top.child(
            text(notice.clone())
                .key("group-continue-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    if !pending_actions.is_empty()
        || state.group_pending_error.is_some()
        || state.group_pending_notice.is_some()
    {
        top = top.child(group_room_pending_section(
            state,
            &roster,
            &pending_actions,
            p,
        ));
    }
    if let Some(error) = feed.as_ref().and_then(|feed| feed.error.clone()) {
        top = top.child(
            row()
                .key("group-room-read-error")
                .role("alert")
                .w_full()
                .items_center()
                .gap(8.0)
                .px(10.0)
                .py(6.0)
                .radius(8.0)
                .fill(p.danger_bg)
                .border(1.0, p.danger)
                .child(
                    text(error)
                        .key("group-room-read-error-text")
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                )
                .child(group_room_inline_button(
                    "group-room-refresh",
                    "Refresh",
                    p,
                    |s| s.refresh_group_room_feed(),
                )),
        );
    }

    let mut tools: HashMap<String, Vec<(String, bool)>> = HashMap::new();
    if let Some(feed) = feed.as_ref() {
        for event in &feed.events {
            if event.kind != "turn.tools" {
                continue;
            }
            let Some(message_id) = event
                .payload
                .get("message_event_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            let Some(items) = event.payload.get("tools").and_then(Value::as_array) else {
                continue;
            };
            let records = items
                .iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.to_owned();
                    let ok = item.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    Some((name, ok))
                })
                .collect::<Vec<_>>();
            if !records.is_empty() {
                tools.insert(message_id.to_owned(), records);
            }
        }
    }

    let mut transcript_col = col()
        .key("group-room-transcript-column")
        .w_full()
        .max_w(760.0)
        .self_center()
        .gap(3.0)
        .py(10.0);
    let loaded = feed.as_ref().is_some_and(|feed| feed.loaded);
    let loading = feed
        .as_ref()
        .is_none_or(|feed| feed.loading && !feed.loaded);
    let events = feed
        .as_ref()
        .map(|feed| feed.events.as_slice())
        .unwrap_or(&[]);
    if loading && events.is_empty() {
        transcript_col = transcript_col.child(
            text("Loading group chat…".to_owned())
                .key("group-room-loading")
                .role("status")
                .w_full()
                .py(20.0)
                .center()
                .font(BODY)
                .color(p.text_muted),
        );
    } else if loaded && events.is_empty() && feed.as_ref().is_some_and(|feed| feed.error.is_none())
    {
        transcript_col = transcript_col.child(
            col()
                .key("group-room-empty")
                .w_full()
                .items_center()
                .gap(4.0)
                .py(24.0)
                .child(
                    text("No messages in this group chat yet.".to_owned())
                        .font(SMALL_STRONG)
                        .color(p.text_muted),
                )
                .child(
                    text("Start the discussion from the composer below.".to_owned())
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        );
    } else {
        let mut handoffs_by_seq: HashMap<i64, Vec<&hermes_protocol::GroupRoomHandoff>> =
            HashMap::new();
        for handoff in &handoffs {
            handoffs_by_seq
                .entry(handoff.after_seq)
                .or_default()
                .push(handoff);
        }
        for event in events {
            if let Some(rendered) = group_room_event_row(state, event, &roster, &tools, p) {
                transcript_col = transcript_col.child(rendered);
            }
            if let Some(after) = handoffs_by_seq.get(&event.seq) {
                for handoff in after {
                    let from = group_room_name_for_id(&roster, &handoff.from);
                    let to = group_room_name_for_id(&roster, &handoff.to);
                    transcript_col = transcript_col.child(group_room_activity_row(
                        format!("group-handoff-{}-{}", handoff.after_seq, handoff.to),
                        format!("{from} handed off to {to}"),
                        p,
                    ));
                }
            }
        }
    }

    let bar = ScrollBarStyle::native(p.text_faint, p.text_muted)
        .inside()
        .width(6.0)
        .hover_width(8.0)
        .track_inset(6.0)
        .min_thumb(36.0)
        .fade(
            Curve::tween(0.16, Easing::EASE),
            Curve::tween(0.24, Easing::EASE),
        );
    let transcript = el()
        .key("group-room-transcript")
        .role("log")
        .label(format!("Transcript of {room_name}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_anchor()
        .scroll_edge_fade(18.0)
        .scroll_bar_styled(bar)
        .px(4.0)
        .child(transcript_col);

    let mut composer = col()
        .key("group-composer")
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(8.0)
        .radius(14.0)
        .fill(p.panel)
        .border(1.0, p.border);
    if let Some(reply) = state.group_reply.as_ref() {
        let mut chip = row()
            .key("group-reply-chip")
            .w_full()
            .items_center()
            .gap(6.0)
            .px(8.0)
            .py(5.0)
            .radius(8.0)
            .fill(p.accent_soft)
            .border(1.0, p.accent)
            .child(
                text(format!("Replying to {}: \"{}\"", reply.author, reply.quote))
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap()
                    .font(SMALL)
                    .color(p.accent),
            );
        if let Some(thread) = reply.thread_id.as_deref() {
            let count = state.group_room_thread_message_count(thread);
            chip = chip.child(
                text(format!(
                    "Thread · {count} message{}",
                    if count == 1 { "" } else { "s" }
                ))
                .key("group-reply-thread")
                .font(SMALL)
                .color(p.text_muted),
            );
        }
        chip = chip
            .child(group_room_inline_button(
                "group-thread-new-message",
                "New message",
                p,
                |s| {
                    s.focus_group_room_new_message();
                },
            ))
            .child(group_room_inline_button(
                "group-reply-cancel",
                "Cancel",
                p,
                |s| s.clear_group_room_reply(),
            ));
        composer = composer.child(chip);
    }
    if !state.group_composer_attachments.is_empty() {
        let mut strip = row()
            .key("group-composer-attachments")
            .w_full()
            .flex_wrap()
            .gap(6.0)
            .px(2.0)
            .pt(2.0);
        for attachment in state.group_composer_attachments.iter() {
            strip = strip.child(group_composer_attachment_chip(attachment, state, p));
        }
        composer = composer.child(strip);
    }
    if let Some(error) = state.group_attachment_error.as_ref() {
        composer = composer.child(
            text(error.clone())
                .key("group-attachment-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    let field = text_input(
        &state.group_composer_draft,
        TextStyle::new(14.0, 400.0).lh(21.5),
    )
    .key("group-composer-input")
    .label("Message group chat")
    .placeholder("Message group chat…", p.text_faint)
    .color(p.text)
    .selection_color(p.selection)
    .grow(1.0)
    .min_w(0.0)
    .min_h(42.0)
    .max_h(120.0)
    .px(8.0)
    .py(7.0)
    .disabled(state.group_send_busy)
    .on_input_paste(
        |s: &mut State, content: &rune::ClipboardContent, tx: &mut rune::Tx| {
            if !s.group_offers_method(hermes_protocol::GROUPS_ATTACHMENT_UPLOAD) {
                return false;
            }
            let mut handled = false;
            if let Some(image) = content.image() {
                s.add_group_pasted_image(image.png().to_vec());
                handled = true;
            }
            if !content.files().is_empty() {
                s.add_group_attachment_paths(content.files());
                handled = true;
            }
            if handled {
                tx.instant();
            }
            handled
        },
    )
    .on_edit(|s: &mut State| &mut s.group_composer_draft);
    let send = button(
        "group-composer-send",
        "Send",
        p,
        ButtonKind::Primary,
        state.can_send_group_message(),
        |s| s.send_group_message(),
    );
    let mut input_row = row().w_full().items_end().gap(8.0);
    if state.group_offers_method(hermes_protocol::GROUPS_ATTACHMENT_UPLOAD) {
        let enabled = state.can_attach_group_files();
        let mut attach = row()
            .key("group-composer-attach")
            .role("button")
            .label("Attach files")
            .focusable(enabled)
            .press_on_return()
            .size(38.0, 38.0)
            .center()
            .radius(9.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft)
            .child(
                text("+".to_owned())
                    .font(TextStyle::new(20.0, 500.0).lh(24.0))
                    .color(if enabled { p.text } else { p.text_faint }),
            );
        if enabled {
            attach = attach.hover_fill(p.hover).press_fill(p.selected).on_press(
                |_: &mut State, tx: &mut rune::Tx| {
                    let options = FileDialogOptions {
                        title: "Attach files to group chat".into(),
                        ..Default::default()
                    };
                    tx.open_files(
                        options,
                        |s: &mut State, result, tx: &mut rune::Tx| match result {
                            Ok(Some(paths)) => {
                                s.add_group_attachment_paths(&paths);
                                tx.instant();
                            }
                            Ok(None) => {}
                            Err(error) => {
                                s.group_attachment_error =
                                    Some(format!("File dialog unavailable: {error}"));
                                tx.instant();
                            }
                        },
                    );
                },
            );
        } else {
            attach = attach.disabled(true);
        }
        input_row = input_row.child(attach);
    }
    input_row = input_row.child(field);
    if state.group_send_retry_visible() {
        input_row = input_row.child(button(
            "group-send-retry",
            "Retry",
            p,
            ButtonKind::Secondary,
            true,
            |s| s.retry_group_message(),
        ));
    }
    input_row = input_row.child(send);
    composer = composer.child(input_row);
    if !state.group_send_journal_loaded && state.group_send_journal_error.is_none() {
        composer = composer.child(
            text("Reading saved message…".to_owned())
                .key("group-send-loading")
                .role("status")
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    if let Some(error) = state.group_send_journal_error.as_ref() {
        composer = composer.child(
            row()
                .key("group-send-journal-error")
                .role("alert")
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(error.clone())
                        .key("group-send-journal-error-text")
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                )
                .child(group_room_inline_button(
                    "group-send-journal-reload",
                    "Try reading again",
                    p,
                    |s| s.load_group_send_journal(),
                )),
        );
    }
    if state.group_send_busy {
        composer = composer.child(
            text("Sending…".to_owned())
                .key("group-send-busy")
                .role("status")
                .font(SMALL)
                .color(p.accent),
        );
    }
    if let Some(error) = state.group_send_error.as_ref() {
        composer = composer.child(
            text(error.clone())
                .key("group-composer-send-error")
                .role("alert")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger),
        );
    }
    if let Some(notice) = state.group_send_notice.as_ref() {
        composer = composer.child(
            text(notice.clone())
                .key("group-send-notice")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    let mut footer = row()
        .key("group-composer-footer")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .px(2.0);
    if let Some(cycle) = cycle.as_ref() {
        footer = footer.child(
            text(group_room_cycle_label(cycle))
                .key("group-composer-cycle")
                .font(SMALL_STRONG)
                .color(p.text_muted),
        );
    }
    if state.group_room_stop_requested() {
        footer = footer.child(
            text("Stop requested — waiting for the gateway to confirm no work remains.".to_owned())
                .key("group-composer-stop-requested")
                .font(SMALL)
                .color(p.warning),
        );
    } else if state.group_room_stopped() {
        footer = footer.child(
            text("Stopped.".to_owned())
                .key("group-composer-stopped")
                .font(SMALL_STRONG)
                .color(p.text_muted),
        );
    }
    footer = footer.child(el().grow(1.0)).child(
        text("Up to 8 files · 15 MB each · 25 MB total".to_owned())
            .key("group-composer-note")
            .font(SMALL)
            .color(p.text_faint),
    );
    composer = composer.child(footer);

    col()
        .key("groups-panel")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(
            col()
                .key("group-room-workspace")
                .w_full()
                .h_full()
                .max_w(960.0)
                .min_h(0.0)
                .self_center()
                .px(24.0)
                .pt(16.0)
                .pb(12.0)
                .gap(6.0)
                .child(top)
                .child(transcript)
                .child(composer),
        )
}

fn group_composer_attachment_chip(
    attachment: &crate::state::GroupComposerAttachment,
    state: &State,
    p: &Palette,
) -> El {
    let uploading = attachment.uploading;
    let failed = attachment.error.is_some();
    let detail = if uploading {
        "Uploading…".to_owned()
    } else if let Some(error) = attachment.error.as_ref() {
        clip(error, 42)
    } else if attachment.manifest.is_some() {
        format_bytes(attachment.size.max(0) as usize)
    } else {
        "Queued".to_owned()
    };
    let icon = match attachment.kind.as_str() {
        "image" => "IMG",
        "pdf" => "PDF",
        _ => "FILE",
    };
    let id = attachment.local_id;
    let mut chip = row()
        .key(format!("group-attachment-{id}"))
        .role("group")
        .label(format!("Attachment {}", attachment.name))
        .items_center()
        .gap(6.0)
        .h(40.0)
        .pl(6.0)
        .pr(4.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, if failed { p.danger } else { p.border_soft })
        .child(
            row()
                .size(26.0, 26.0)
                .center()
                .radius(7.0)
                .fill(p.panel)
                .border(1.0, p.border_soft)
                .child(
                    text(icon.to_owned())
                        .font(TextStyle::new(8.5, 700.0).lh(11.0))
                        .color(p.text_muted),
                ),
        )
        .child(
            col()
                .max_w(190.0)
                .gap(0.0)
                .child(
                    text(clip(&attachment.name, 30))
                        .font(SMALL_STRONG)
                        .color(p.text)
                        .truncate(),
                )
                .child(
                    text(detail)
                        .font(SMALL)
                        .color(if failed { p.danger } else { p.text_faint })
                        .truncate(),
                ),
        );
    if failed && attachment.manifest.is_none() {
        let mut retry = mini_action_button(&format!("group-attachment-retry-{id}"), "Retry", p);
        if !state.group_attachments_uploading() {
            retry = retry.on_press(move |s: &mut State| {
                s.retry_group_composer_attachment(id);
            });
        } else {
            retry = retry.disabled(true);
        }
        chip = chip.child(retry);
    }
    if !uploading {
        chip = chip.child(
            row()
                .key(format!("group-attachment-remove-{id}"))
                .role("button")
                .label(format!("Remove {}", attachment.name))
                .focusable(true)
                .press_on_return()
                .size(22.0, 22.0)
                .center()
                .radius(5.0)
                .hover_fill(p.hover)
                .press_fill(p.selected)
                .on_press(move |s: &mut State| s.remove_group_composer_attachment(id))
                .child(text("×".to_owned()).font(SMALL_STRONG).color(p.text_muted)),
        );
    }
    chip
}

fn group_room_event_attachments(state: &State, event: &GroupLogEvent, p: &Palette) -> Option<El> {
    let binding = state.selected_group_room.as_ref()?;
    let attachments = event
        .payload
        .get("attachments")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|value| {
                    hermes_protocol::parse_group_attachment_manifest(value, false).ok()
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if attachments.is_empty() {
        return None;
    }
    let downloads_offered = state.group_offers_method(hermes_protocol::GROUPS_ATTACHMENT_DOWNLOAD);
    let current_room = event.room_id == binding.room_id;
    let event_id = event.event_id.trim().to_owned();
    let download_allowed = downloads_offered && current_room && !event_id.is_empty();
    let seq = event.seq;
    let mut col_el = col()
        .key(format!("group-event-{seq}-attachments"))
        .w_full()
        .min_w(0.0)
        .gap(4.0);
    if download_allowed {
        for attachment in attachments.iter().filter(|item| item.kind == "image") {
            let preview_key = State::group_attachment_preview_key(&attachment.attachment_id);
            if let Some(entry) = state.media_entry(&preview_key)
                && let crate::media::MediaStatus::Ready(image) = &entry.status
            {
                let dims = image
                    .intrinsic_size()
                    .or_else(|| image.size().map(|[w, h]| [w as f32, h as f32]));
                if let Some([width, height]) = dims.filter(|[w, h]| *w > 0.0 && *h > 0.0) {
                    let max_w = 240.0;
                    let max_h = 180.0;
                    let scale = (max_w / width).min(max_h / height).min(1.0);
                    let display_w = (width * scale).max(1.0);
                    let display_h = (height * scale).max(1.0);
                    col_el = col_el.child(
                        el().key(format!(
                            "group-event-{seq}-preview-{}",
                            attachment.attachment_id
                        ))
                        .w(display_w)
                        .h(display_h)
                        .radius(9.0)
                        .clip_rounded(9.0)
                        .pixels_fit(image.pixels(), SurfaceFit::Fit)
                        .role("img")
                        .label(format!("Preview {}", attachment.name)),
                    );
                }
            }
        }
    }
    let mut strip = row()
        .key(format!("group-event-{seq}-attachment-chips"))
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(5.0);
    for attachment in attachments {
        let icon = match attachment.kind.as_str() {
            "image" => "IMG",
            "pdf" => "PDF",
            _ => "FILE",
        };
        let mut chip = row()
            .key(format!(
                "group-event-{seq}-attachment-{}",
                attachment.attachment_id
            ))
            .role("group")
            .label(format!("Attachment {}", attachment.name))
            .items_center()
            .gap(4.0)
            .h(26.0)
            .pl(6.0)
            .pr(3.0)
            .radius(8.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft)
            .child(
                text(icon.to_owned())
                    .font(TextStyle::new(8.0, 700.0).lh(10.0))
                    .color(p.text_faint),
            )
            .child(
                text(format!(
                    "{} · {}",
                    clip(&attachment.name, 28),
                    format_bytes(attachment.size.max(0) as usize)
                ))
                .font(SMALL)
                .color(p.text_muted),
            );
        if download_allowed {
            let download_event = event_id.clone();
            let download_id = attachment.attachment_id.clone();
            let suggested = hermes_protocol::safe_group_attachment_download_name(&attachment.name);
            chip = chip.child(
                row()
                    .key(format!(
                        "group-event-{seq}-download-{}",
                        attachment.attachment_id
                    ))
                    .role("button")
                    .label(format!("Download {}", attachment.name))
                    .focusable(true)
                    .press_on_return()
                    .h(20.0)
                    .px(6.0)
                    .center()
                    .radius(5.0)
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |_: &mut State, tx: &mut rune::Tx| {
                        let options = FileDialogOptions {
                            title: "Save attachment".into(),
                            file_name: Some(suggested.clone()),
                            confirm_label: Some("Save".into()),
                            ..Default::default()
                        };
                        let event_id = download_event.clone();
                        let attachment_id = download_id.clone();
                        tx.save_file(options, move |s: &mut State, result, tx: &mut rune::Tx| {
                            match result {
                                Ok(Some(path)) => {
                                    s.start_group_attachment_download(
                                        &event_id,
                                        &attachment_id,
                                        path,
                                    );
                                    tx.instant();
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    s.group_download_error =
                                        Some(format!("Save dialog unavailable: {error}"));
                                    tx.instant();
                                }
                            }
                        });
                    })
                    .child(text("Save".to_owned()).font(SMALL_STRONG).color(p.text)),
            );
        }
        strip = strip.child(chip);
    }
    col_el = col_el.child(strip);
    Some(col_el)
}

fn group_room_event_row(
    state: &State,
    event: &GroupLogEvent,
    roster: &[GroupRoomMember],
    tools: &HashMap<String, Vec<(String, bool)>>,
    p: &Palette,
) -> Option<El> {
    // Reuse the main renderer with a palette captured by replacing the temporary helper below.
    // (Implemented inline by the palette-carrying copy below.)
    let seq = event.seq;
    let parent_key = format!("group-event-{seq}");
    if event.kind == "room.members_changed" {
        let parse = |key: &str| -> Vec<GroupRoomMember> {
            event
                .payload
                .get(key)
                .and_then(Value::as_array)
                .and_then(|items| {
                    serde_json::from_value::<Vec<GroupRoomMember>>(Value::Array(items.clone())).ok()
                })
                .unwrap_or_default()
        };
        let previous = parse("previous_members");
        let current = parse("members");
        let before: HashSet<&str> = previous.iter().map(|m| m.member_id.as_str()).collect();
        let after: HashSet<&str> = current.iter().map(|m| m.member_id.as_str()).collect();
        let removed: Vec<&GroupRoomMember> = previous
            .iter()
            .filter(|m| !after.contains(m.member_id.as_str()))
            .collect();
        let added: Vec<&GroupRoomMember> = current
            .iter()
            .filter(|m| !before.contains(m.member_id.as_str()))
            .collect();
        if removed.is_empty() && added.is_empty() {
            return None;
        }
        let mut rows = col().key(parent_key).w_full().gap(2.0);
        for member in removed {
            rows = rows.child(group_room_activity_row(
                format!("group-event-{seq}-removed-{}", member.member_id),
                format!("{} left the group chat", group_room_member_name(member)),
                p,
            ));
        }
        for member in added {
            rows = rows.child(group_room_activity_row(
                format!("group-event-{seq}-added-{}", member.member_id),
                format!("{} joined the group chat", group_room_member_name(member)),
                p,
            ));
        }
        return Some(rows);
    }
    if event.kind == "room.routed" {
        let ids: Vec<String> = event
            .payload
            .get("member_ids")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| {
                roster
                    .iter()
                    .find(|member| &member.member_id == id)
                    .map(group_room_member_name)
            })
            .filter(|name| !name.is_empty())
            .collect();
        let everyone = event
            .payload
            .get("everyone")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let fallback = event
            .payload
            .get("fallback")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text_value = if fallback {
            "Routing fell back to everyone".to_owned()
        } else if everyone {
            "Everyone was asked".to_owned()
        } else if names.is_empty() {
            return None;
        } else {
            format!("Assigned to {}", names.join(", "))
        };
        return Some(
            row()
                .key(parent_key.clone())
                .w_full()
                .justify_center()
                .py(2.0)
                .child(
                    text(text_value)
                        .key(format!("group-event-{seq}-routed"))
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        );
    }
    if event.kind == "room.continued" {
        return Some(
            row()
                .key(parent_key)
                .w_full()
                .justify_center()
                .py(2.0)
                .child(
                    text("Discussion continued".to_owned())
                        .key(format!("group-event-{seq}-continued"))
                        .font(SMALL)
                        .color(p.text_muted),
                ),
        );
    }
    if event.kind == "room.assignment" {
        let lead = event
            .payload
            .get("lead_member_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let lead_name = if lead.is_empty() {
            "Lead".to_owned()
        } else {
            group_room_name_for_id(roster, lead)
        };
        let names: Vec<String> = event
            .payload
            .get("member_ids")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| group_room_name_for_id(roster, id))
                    .collect()
            })
            .unwrap_or_default();
        let fallback = event
            .payload
            .get("fallback")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text_value = if fallback {
            format!("{lead_name} fell back to everyone")
        } else if names.is_empty() {
            format!("{lead_name} made no assignment")
        } else {
            format!("{lead_name} gave this to {}", names.join(", "))
        };
        return Some(
            row()
                .key(parent_key)
                .w_full()
                .justify_center()
                .py(2.0)
                .child(
                    text(text_value)
                        .key(format!("group-event-{seq}-assignment"))
                        .font(SMALL)
                        .color(p.text_muted),
                ),
        );
    }
    let notice = match event.kind.as_str() {
        "turn.failed" => {
            let reason_code = event
                .payload
                .get("reason_code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let error = event
                .payload
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let reason = if !reason_code.is_empty() {
                reason_code.to_owned()
            } else {
                error
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("")
                    .to_owned()
            };
            Some(("Turn failed", reason))
        }
        "turn.cancelled" => Some(("Turn cancelled", String::new())),
        "turn.deferred" => {
            let reason = event
                .payload
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let detail = if reason == "member_unavailable" {
                "The bot did not answer".to_owned()
            } else {
                reason.to_owned()
            };
            Some(("Turn deferred", detail))
        }
        "member.unavailable" => {
            let reason = event
                .payload
                .get("error")
                .and_then(Value::as_str)
                .or_else(|| event.payload.get("reason_code").and_then(Value::as_str))
                .unwrap_or("")
                .trim();
            Some(("Member unavailable", reason.to_owned()))
        }
        "room.stop_requested" => Some(("Stop requested", String::new())),
        "room.disbanded" => Some(("This group chat was disbanded", String::new())),
        "authority.lost" => Some(("Room authority was lost", String::new())),
        "room.activity" => match event
            .payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
        {
            "settled" => Some(("Discussion settled", String::new())),
            "bounded" => {
                if event.payload.get("reason_code").and_then(Value::as_str) == Some("max_messages")
                {
                    Some(("Message limit reached", String::new()))
                } else {
                    Some(("Work limit reached", String::new()))
                }
            }
            _ => None,
        },
        _ => None,
    };
    if let Some((label, detail)) = notice {
        let author = group_room_author(event, roster).0;
        let headline = if author.trim().is_empty() {
            label.to_owned()
        } else {
            format!("{author} · {label}")
        };
        let body = if detail.trim().is_empty() {
            headline
        } else {
            format!("{headline}: {}", detail.trim())
        };
        return Some(
            row().key(parent_key).w_full().items_start().pt(2.0).child(
                text(body)
                    .key(format!("group-event-{seq}-notice"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            ),
        );
    }
    if !group_room_message_kind(event) {
        return None;
    }
    let (author, handle, scheduled) = group_room_author(event, roster);
    let text_value = {
        let text = event
            .payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !text.is_empty() {
            text
        } else {
            event
                .payload
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
        }
    };
    let is_user = event.kind == "message.user" && event.actor.kind != "member";
    let mut meta = row().items_center().gap(6.0);
    meta = meta.child(
        text(author.clone())
            .key(format!("group-event-{seq}-author"))
            .font(SMALL_STRONG)
            .color(if is_user { p.text_muted } else { p.text }),
    );
    if let Some(handle) = handle.as_ref() {
        let show_handle = !author.eq_ignore_ascii_case(handle)
            && !author
                .to_lowercase()
                .contains(&format!("@{}", handle.to_lowercase()));
        if show_handle {
            meta = meta.child(text(format!("@{handle}")).font(SMALL).color(p.text_faint));
        }
    }
    if scheduled {
        meta = meta.child(
            text("Scheduled".to_owned())
                .key(format!("group-event-{seq}-badge"))
                .font(CODE_LABEL)
                .color(p.accent),
        );
    }
    if event.created_at.is_finite() && event.created_at > 0.0 {
        let stamp = relative_time(event.created_at);
        if !stamp.is_empty() {
            meta = meta.child(text(stamp).font(SMALL).color(p.text_faint));
        }
    }
    if let Some(thread) = event
        .payload
        .get("thread_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|thread| !thread.is_empty())
    {
        meta = meta.child(
            text(format!("Thread · {thread}"))
                .key(format!("group-event-{seq}-thread"))
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    if !text_value.trim().is_empty() {
        meta = meta.child(group_room_inline_button(
            &format!("group-event-{seq}-reply"),
            "Reply",
            p,
            move |s: &mut State| {
                s.reply_to_group_event(seq);
            },
        ));
    }
    let mut body = col().min_w(0.0).gap(3.0).grow(1.0).child(meta).child(
        col()
            .key(format!("group-event-{seq}-text"))
            .w_full()
            .min_w(0.0)
            .child(render_group_safe_markdown(
                &format!("group-event-{seq}-content"),
                text_value,
                p,
            )),
    );
    if let Some(records) = tools
        .get(&event.event_id)
        .filter(|records| !records.is_empty())
    {
        let summary = records
            .iter()
            .map(|(name, ok)| format!("{name} {}", if *ok { "ok" } else { "failed" }))
            .collect::<Vec<_>>()
            .join(", ");
        body = body.child(
            text(format!("Tools: {summary}"))
                .key(format!("group-event-{seq}-tools"))
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    if let Some(attachments) = group_room_event_attachments(state, event, p) {
        body = body.child(attachments);
    }
    let mut row_el = row()
        .key(parent_key)
        .w_full()
        .items_start()
        .gap(9.0)
        .py(4.0);
    if is_user {
        row_el = row_el.justify_end();
        body = body.max_w(640.0);
    } else {
        let initial = author
            .chars()
            .next()
            .and_then(|ch| ch.to_uppercase().next())
            .unwrap_or('B')
            .to_string();
        row_el = row_el.child(
            el().size(28.0, 28.0)
                .radius(14.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .center()
                .child(text(initial).font(SMALL_STRONG).color(p.text_muted)),
        );
    }
    Some(row_el.child(body))
}

fn agents_panel(state: &State, p: &Palette) -> El {
    let query = state.agent_search.text.trim().to_lowercase();
    let mut directory = col().key("agent-directory-list").w_full().gap(3.0);
    let mut visible_agents = 0usize;
    for (index, profile) in state.profiles.iter().enumerate() {
        let selected = state.agent_settings_profile.as_deref() == Some(profile.name.as_str());
        let name = profile.name.clone();
        let label = profile_label_for(profile);
        let description = agent_avatar::profile_description(profile);
        if !agent_matches_search(profile, &label, &description, &query) {
            continue;
        }
        visible_agents += 1;
        let mut row_el = row()
            .key(format!("agent-row-{index}"))
            .role("button")
            .label(format!("Edit agent {label}"))
            .checked(selected)
            .focusable(!state.agent_busy)
            .press_on_return()
            .w_full()
            .items_center()
            .gap(9.0)
            .px(9.0)
            .py(8.0)
            .radius(9.0)
            .fill(if selected {
                p.selected
            } else {
                Color::TRANSPARENT
            })
            .border(
                1.0,
                if selected {
                    p.border
                } else {
                    Color::TRANSPARENT
                },
            )
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .child(agent_avatar(state, profile, 30.0, p))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(label)
                            .w_full()
                            .truncate()
                            .font(if selected { SMALL_STRONG } else { BODY })
                            .color(if selected { p.text } else { p.text_muted }),
                    )
                    .child(
                        text(if description.is_empty() {
                            profile.name.clone()
                        } else {
                            description
                        })
                        .w_full()
                        .truncate()
                        .font(SMALL)
                        .color(p.text_faint),
                    ),
            );
        if state.agent_busy {
            row_el = row_el.disabled(true);
        } else {
            row_el = row_el.on_press(move |s: &mut State| s.select_agent_for_settings(&name));
        }
        directory = directory.child(row_el);
    }
    if state.profiles.is_empty() {
        directory = directory.child(
            text("No agent roster was reported by this gateway.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .padding(8.0),
        );
    } else if visible_agents == 0 {
        directory = directory.child(
            text(format!(
                "No agents match \"{}\".",
                state.agent_search.text.trim()
            ))
            .key("agent-search-empty")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted)
            .padding(8.0),
        );
    }

    let directory_pane = col()
        .key("agent-directory")
        .w_full()
        .gap(8.0)
        .child(directory);
    let directory_header = row()
        .key("agent-sidebar-top-row")
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            text("AGENTS")
                .font(TextStyle::new(10.5, 700.0).lh(14.0))
                .color(p.text_faint),
        )
        .child(el().grow(1.0))
        .child(agent_action_button(
            "agent-create",
            "New agent",
            !state.agent_busy && !state.agent_manage_busy,
            p,
            |s| s.open_create_agent_dialog(None),
        ));

    let can_back = !state.agent_busy
        && !state.agent_manage_busy
        && !state.agent_soul_busy
        && !state.agent_model_busy
        && !state.agent_description_busy
        && !state.agent_capabilities_busy
        && !state.agent_config_busy;
    let search = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .h(36.0)
        .px(9.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            icon(&glyphs::SEARCH, 14.0)
                .color(p.text_faint)
                .a11y_hidden(),
        )
        .child(
            text_input(&state.agent_search, TextStyle::new(13.0, 400.0).lh(18.0))
                .key("agent-search")
                .label("Search agents")
                .placeholder("Search agents", p.text_faint)
                .single_line()
                .color(p.text)
                .selection_color(p.selection)
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .px(0.0)
                .py(4.0)
                .fill(Color::TRANSPARENT)
                .border(0.0, Color::TRANSPARENT)
                .focus_border(p.accent)
                .on_edit(|s: &mut State| &mut s.agent_search),
        );

    let active_tab_key = match state.agent_section {
        crate::state::AgentSection::General => "agent-tab-general",
        crate::state::AgentSection::Instructions => "agent-tab-instructions",
        crate::state::AgentSection::Model => "agent-tab-model",
        crate::state::AgentSection::Chat => "agent-tab-chat",
        crate::state::AgentSection::Memory => "agent-tab-memory",
        crate::state::AgentSection::Workspace => "agent-tab-workspace",
        crate::state::AgentSection::Limits => "agent-tab-limits",
        crate::state::AgentSection::Safety => "agent-tab-safety",
        crate::state::AgentSection::Skills => "agent-tab-skills",
        crate::state::AgentSection::Toolsets => "agent-tab-toolsets",
        crate::state::AgentSection::McpServers => "agent-tab-mcp",
    };
    let sidebar = col()
        .key("agent-sidebar")
        .w(312.0)
        .h_full()
        .min_h(0.0)
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border_soft)
        .px(18.0)
        .py(20.0)
        .gap(14.0)
        .child(full_page_back_button(
            "agents-back-to-app",
            can_back,
            p,
            |s| s.close_agents_panel(),
        ))
        .child(search)
        .child(directory_header)
        .child(
            col()
                .key("agent-sidebar-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_margin(12.0)
                .child(
                    col()
                        .key("agent-sidebar-content")
                        .w_full()
                        .pr(8.0)
                        .pb(28.0)
                        .gap(14.0)
                        .child(directory_pane)
                        .child(
                            row()
                                .w_full()
                                .px(6.0)
                                .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
                        )
                        .child(agent_section_tabs(state, p))
                        .child(
                            text("Profiles, SOUL.md, model pins and config are stored on the gateway.")
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.text_faint),
                        )
                        .child(
                            el()
                                .key(format!("agent-sidebar-reveal-{active_tab_key}"))
                                .size(0.0, 0.0)
                                .absolute(0.0, 0.0)
                                .on_mount(move |_: &mut State, tx: &mut rune::Tx| {
                                    tx.scroll_center_unless_visible_in_instant(
                                        "agent-sidebar-scroll",
                                        active_tab_key,
                                    );
                                }),
                        ),
                )
                .scroll_bar_styled(avatar_scroll_bar(p)),
        )
        .child(
            text("Esc returns to the application")
                .w_full()
                .font(SMALL)
                .color(p.text_faint),
        );

    let subtitle = match state.agent_dialog {
        crate::state::AgentDialog::Create => {
            "Create a new agent or duplicate an existing one with its own folder.".to_owned()
        }
        crate::state::AgentDialog::Rename => {
            "Rename the selected agent or edit the builtin default's display name.".to_owned()
        }
        crate::state::AgentDialog::Delete => {
            "Review the deletion before removing the agent from the gateway.".to_owned()
        }
        crate::state::AgentDialog::None => state
            .agent_profile()
            .map(|profile| {
                format!(
                    "Configure {} ({}) — identity, model, behavior, safety and capabilities.",
                    profile_label_for(profile),
                    profile.name
                )
            })
            .unwrap_or_else(|| {
                "Create or select an agent to configure its identity, instructions and model."
                    .to_owned()
            }),
    };
    let header = row()
        .w_full()
        .items_start()
        .gap(16.0)
        .px(40.0)
        .pt(28.0)
        .pb(20.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text("Agent configuration")
                        .key("agents-title")
                        .font(PAGE_TITLE)
                        .color(p.text),
                )
                .child(
                    text(subtitle)
                        .w_full()
                        .wrap()
                        .font(BODY)
                        .color(p.text_muted),
                ),
        )
        .child(if state.agent_busy {
            text("Saving…")
                .key("agent-saving")
                .font(SMALL)
                .color(p.accent)
        } else {
            el()
        });

    let mut detail = col().key("agent-detail").w_full().gap(12.0);
    if let Some(error) = &state.agent_error {
        detail = detail.child(
            text(error.clone())
                .key("agent-error-banner")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.danger)
                .px(12.0)
                .py(9.0)
                .radius(9.0)
                .fill(p.danger_bg)
                .border(1.0, p.danger),
        );
    }
    match state.agent_dialog {
        crate::state::AgentDialog::Create => {
            detail = detail.child(
                col()
                    .w_full()
                    .max_w(680.0)
                    .child(agent_create_dialog(state, p)),
            );
        }
        crate::state::AgentDialog::Rename => {
            detail = detail.child(
                col()
                    .w_full()
                    .max_w(680.0)
                    .child(agent_rename_dialog(state, p)),
            );
        }
        crate::state::AgentDialog::Delete => {
            detail = detail.child(
                col()
                    .w_full()
                    .max_w(680.0)
                    .child(agent_delete_dialog(state, p)),
            );
        }
        crate::state::AgentDialog::None => {
            if let Some(profile) = state.agent_profile() {
                let body = match state.agent_section {
                    crate::state::AgentSection::General => agent_identity_editor(state, profile, p),
                    crate::state::AgentSection::Instructions => agent_instructions_editor(state, p),
                    crate::state::AgentSection::Model => agent_model_editor(state, profile, p),
                    crate::state::AgentSection::Chat
                    | crate::state::AgentSection::Memory
                    | crate::state::AgentSection::Workspace
                    | crate::state::AgentSection::Limits => {
                        agent_config_editor(state, state.agent_section, p)
                    }
                    crate::state::AgentSection::Safety => col()
                        .w_full()
                        .gap(14.0)
                        .child(agent_device_block(state, &profile.name, p))
                        .child(agent_config_editor(state, state.agent_section, p)),
                    crate::state::AgentSection::Skills => agent_skills_editor(state, p),
                    crate::state::AgentSection::Toolsets => agent_toolsets_editor(state, p),
                    crate::state::AgentSection::McpServers => agent_mcp_editor(state, p),
                };
                detail = detail.child(
                    col()
                        .key("agent-section-card")
                        .w_full()
                        .px(20.0)
                        .py(18.0)
                        .radius(13.0)
                        .fill(p.panel)
                        .border(1.0, p.border)
                        .child(body),
                );
            } else {
                detail = detail.child(
                    col()
                        .key("agent-empty-detail")
                        .w_full()
                        .items_center()
                        .justify_center()
                        .py(80.0)
                        .child(
                            text("Create or select an agent to edit its instructions, model and appearance.")
                                .font(BODY)
                                .color(p.text_muted),
                        ),
                );
            }
        }
    }

    let main = col()
        .key("agent-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(p.bg)
        .child(header)
        .child(
            col()
                .key("agent-detail-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .key("agent-content")
                        .w_full()
                        .px(40.0)
                        .pb(32.0)
                        .child(detail),
                )
                .scroll_bar_styled(avatar_scroll_bar(p)),
        );

    row()
        .key("agents-panel")
        .mount_whole()
        .transition(Transition::none())
        .role("dialog")
        .labelled_by("agents-title")
        .w_full()
        .h_full()
        .fill(p.bg)
        .modal(true, State::close_agents_panel)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_agents_panel())
        .child(sidebar)
        .child(main)
}

fn agent_identity_editor(state: &State, profile: &ProfileRow, p: &Palette) -> El {
    let resolved = agent_avatar::resolve_avatar(profile);
    let label = profile_label_for(profile);
    let busy = state.agent_busy;
    let description = agent_avatar::profile_description(profile);
    let management_enabled = !busy && !state.agent_manage_busy;
    let is_default = state.is_default_agent(&profile.name);
    let is_builtin_default = profile.is_default || profile.name == "default";
    let mut identity = col()
        .key("agent-identity")
        .w_full()
        .gap(12.0)
        .child(
            row()
                .key("agent-management-actions")
                .w_full()
                .items_center()
                .gap(6.0)
                .flex_wrap()
                .child(agent_action_button(
                    "agent-rename",
                    "Rename",
                    management_enabled,
                    p,
                    |s| s.open_rename_agent_dialog(),
                ))
                .child(agent_action_button(
                    "agent-duplicate",
                    "Duplicate",
                    management_enabled,
                    p,
                    |s| {
                        let source = s.agent_settings_profile.clone();
                        s.open_create_agent_dialog(source.as_deref());
                    },
                ))
                .child(agent_action_button(
                    "agent-delete",
                    "Delete",
                    management_enabled && !is_builtin_default && !is_default,
                    p,
                    |s| s.open_delete_agent_dialog(),
                ))
                .child(el().grow(1.0))
                .child(if is_default {
                    row()
                        .key("agent-default-badge")
                        .items_center()
                        .gap(4.0)
                        .h(30.0)
                        .px(10.0)
                        .center()
                        .radius(8.0)
                        .fill(p.accent_soft)
                        .border(1.0, p.accent)
                        .child(text("✓ Default agent").font(SMALL_STRONG).color(p.accent))
                } else {
                    agent_action_button(
                        "agent-make-default",
                        "Make default",
                        management_enabled,
                        p,
                        |s| s.make_default_agent(),
                    )
                }),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(agent_avatar(state, profile, 56.0, p).key("agent-avatar-preview"))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(label).font(H2).color(p.text))
                        .child(
                            text(format!("{} · {}", profile.name, profile.path))
                                .w_full()
                                .truncate()
                                .font(SMALL)
                                .color(p.text_faint),
                        )
                        .child(if description.is_empty() {
                            text("No description").font(SMALL).color(p.text_faint)
                        } else {
                            text(description)
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.text_muted)
                        }),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("NAME").font(SMALL_STRONG).color(p.text_faint))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text_input(
                                &state.agent_title_draft,
                                TextStyle::new(13.0, 400.0).lh(18.0),
                            )
                            .key("agent-title-input")
                            .label("Agent name")
                            .placeholder("Agent name", p.text_faint)
                            .single_line()
                            .color(p.text)
                            .selection_color(p.selection)
                            .grow(1.0)
                            .min_w(0.0)
                            .h(34.0)
                            .px(9.0)
                            .py(7.0)
                            .radius(8.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft)
                            .focus_border(p.accent)
                            .on_edit(|s: &mut State| &mut s.agent_title_draft)
                            .on_submit(|s: &mut State, _| s.save_agent_title()),
                        )
                        .child(agent_action_button(
                            "agent-title-save",
                            "Save",
                            !busy,
                            p,
                            |s| s.save_agent_title(),
                        )),
                ),
        );

    identity = identity.child(agent_description_editor(state, p));

    let mut swatches = row()
        .key("agent-color-swatches")
        .w_full()
        .items_center()
        .gap(8.0)
        .flex_wrap();
    for mask in AGENT_MASKS {
        let selected = resolved.mask.id == mask.id;
        let mut swatch = el()
            .key(format!("agent-color-{}", mask.id))
            .role("button")
            .label(format!("Color {}", mask.label))
            .checked(selected)
            .focusable(!busy)
            .press_on_return()
            .size(26.0, 26.0)
            .radius(13.0)
            .fill(rune::hex(mask.solid).unwrap_or(p.accent))
            .border(2.0, if selected { p.text } else { p.border });
        if busy {
            swatch = swatch.disabled(true);
        } else {
            swatch = swatch.on_press(move |s: &mut State| s.set_agent_color(mask.hue));
        }
        swatches = swatches.child(swatch);
    }
    identity = identity.child(
        col()
            .w_full()
            .gap(5.0)
            .child(text("COLOR").font(SMALL_STRONG).color(p.text_faint))
            .child(swatches),
    );

    let artwork_label = if resolved.wants_photo {
        "Custom photo".to_owned()
    } else if resolved.inverted {
        format!("Orb artwork {} / 256 · inverted", resolved.index as u16 + 1)
    } else {
        format!("Orb artwork {} / 256", resolved.index as u16 + 1)
    };
    let inverted = resolved.inverted;
    let upload_available = !busy;
    let mut actions = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .flex_wrap()
        .child(agent_toggle_button(
            "agent-invert",
            "Invert",
            inverted,
            !busy,
            p,
            |s| s.toggle_agent_invert(),
        ))
        .child(agent_action_button(
            "agent-random",
            "Random",
            !busy,
            p,
            |s| s.randomize_agent_orb(),
        ));
    let mut upload = row()
        .key("agent-upload")
        .role("button")
        .label("Upload avatar photo")
        .focusable(upload_available)
        .press_on_return()
        .h(30.0)
        .px(10.0)
        .center()
        .radius(8.0)
        .fill(if upload_available {
            p.panel_alt
        } else {
            p.panel
        })
        .border(1.0, p.border_soft)
        .child(
            text("Upload photo")
                .font(SMALL_STRONG)
                .color(if upload_available {
                    p.text
                } else {
                    p.text_faint
                }),
        );
    if upload_available {
        upload = upload.hover_fill(p.hover).press_fill(p.selected).on_press(
            |_: &mut State, tx: &mut rune::Tx| {
                let options = FileDialogOptions {
                    title: "Choose an avatar image".into(),
                    ..Default::default()
                };
                tx.open_files(
                    options,
                    |s: &mut State, result, tx: &mut rune::Tx| match result {
                        Ok(Some(paths)) => {
                            if let Some(path) = paths.into_iter().next() {
                                s.upload_agent_photo_path(path);
                                tx.instant();
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            s.agent_error = Some(format!("File dialog unavailable: {error}"));
                            tx.instant();
                        }
                    },
                );
            },
        );
    } else {
        upload = upload.disabled(true);
    }
    actions = actions.child(upload);
    if resolved.wants_photo {
        actions = actions.child(agent_action_button(
            "agent-remove-photo",
            "Remove photo",
            !busy,
            p,
            |s| s.remove_agent_photo(),
        ));
    }

    let mut grid_rows = col().key("agent-orb-grid").w_full().gap(3.0);
    for row_index in 0..AVATAR_GRID {
        let mut grid_row = row().w_full().gap(3.0);
        for col_index in 0..AVATAR_GRID {
            let index = (row_index * AVATAR_GRID + col_index) as u8;
            let selected = resolved.index == index && !resolved.wants_photo;
            let mask = resolved.mask;
            let preview_inverted = resolved.inverted;
            let mut cell = el()
                .key(format!("agent-orb-{index}"))
                .role("button")
                .label(format!("Avatar {}", u16::from(index) + 1))
                .checked(selected)
                .focusable(!busy)
                .press_on_return()
                .size(32.0, 32.0)
                .center()
                .radius(16.0)
                .fill(if selected {
                    p.accent_soft
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    2.0,
                    if selected {
                        p.accent
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .child(orb_art(state, index, preview_inverted, mask, 26.0, p));
            if busy {
                cell = cell.disabled(true);
            } else {
                cell = cell.on_press(move |s: &mut State| {
                    s.set_agent_orb(index, preview_inverted);
                });
            }
            grid_row = grid_row.child(cell);
        }
        grid_rows = grid_rows.child(grid_row);
    }
    let grid = col()
        .key("agent-orb-scroll")
        .w_full()
        .h(178.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(grid_rows)
        .scroll_bar_styled(avatar_scroll_bar(p));

    identity = identity.child(
        col()
            .w_full()
            .gap(5.0)
            .child(text("ARTWORK").font(SMALL_STRONG).color(p.text_faint))
            .child(
                text(artwork_label)
                    .key("agent-artwork-label")
                    .font(SMALL)
                    .color(p.text_muted),
            )
            .child(actions)
            .child(grid),
    );
    identity
}

fn agent_section_tabs(state: &State, p: &Palette) -> El {
    let sections = [
        (
            crate::state::AgentSection::General,
            "General",
            "agent-tab-general",
            &glyphs::CIRCLE_CHECK,
        ),
        (
            crate::state::AgentSection::Instructions,
            "Instructions",
            "agent-tab-instructions",
            &glyphs::FILE_TEXT,
        ),
        (
            crate::state::AgentSection::Model,
            "Model",
            "agent-tab-model",
            &glyphs::SPARKLE,
        ),
        (
            crate::state::AgentSection::Chat,
            "Chat",
            "agent-tab-chat",
            &glyphs::KEYBOARD,
        ),
        (
            crate::state::AgentSection::Memory,
            "Memory",
            "agent-tab-memory",
            &glyphs::STAR,
        ),
        (
            crate::state::AgentSection::Workspace,
            "Workspace",
            "agent-tab-workspace",
            &glyphs::FOLDER,
        ),
        (
            crate::state::AgentSection::Limits,
            "Limits",
            "agent-tab-limits",
            &glyphs::CLOCK,
        ),
        (
            crate::state::AgentSection::Safety,
            "Safety",
            "agent-tab-safety",
            &glyphs::LOCK,
        ),
        (
            crate::state::AgentSection::Skills,
            "Skills",
            "agent-tab-skills",
            &glyphs::CHECK,
        ),
        (
            crate::state::AgentSection::Toolsets,
            "Toolsets",
            "agent-tab-toolsets",
            &glyphs::FILE_CODE,
        ),
        (
            crate::state::AgentSection::McpServers,
            "MCP servers",
            "agent-tab-mcp",
            &glyphs::ARROW_RIGHT,
        ),
    ];
    let mut tabs = col().key("agent-tabs").w_full().gap(3.0);
    for (index, (section, label, key, glyph)) in sections.into_iter().enumerate() {
        if index == 0 || index == 3 || index == 8 {
            let heading = match index {
                0 => "CONFIGURATION",
                3 => "BEHAVIOR",
                _ => "CAPABILITIES",
            };
            tabs = tabs.child(
                text(heading)
                    .font(TextStyle::new(10.5, 700.0).lh(14.0))
                    .color(p.text_faint)
                    .px(10.0)
                    .pt(if index == 0 { 0.0 } else { 8.0 })
                    .pb(2.0),
            );
        }
        let selected =
            state.agent_section == section && state.agent_dialog == crate::state::AgentDialog::None;
        let enabled = !state.agent_manage_busy
            && state.agent_dialog == crate::state::AgentDialog::None
            && state.agent_profile().is_some();
        let target_key = key;
        tabs = tabs.child(full_page_nav_item(
            key,
            label,
            glyph,
            selected,
            enabled,
            p,
            move |s, tx| {
                s.set_agent_section(section);
                tx.scroll_center_unless_visible_in_instant("agent-sidebar-scroll", target_key);
                tx.instant();
            },
        ));
    }
    tabs
}

fn agent_description_editor(state: &State, p: &Palette) -> El {
    let busy = state.agent_description_busy;
    let loading = state.agent_describe_loading;
    let editable = !busy && !loading;
    let dirty = state.agent_description_dirty();
    let char_count = state.agent_description_draft.text.chars().count();
    col()
        .key("agent-description-editor")
        .w_full()
        .gap(5.0)
        .child(text("DESCRIPTION").font(SMALL_STRONG).color(p.text_faint))
        .child(
            col()
                .key("agent-description-scroll")
                .w_full()
                .h(74.0)
                .radius(8.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    text_input(
                        &state.agent_description_draft,
                        TextStyle::new(13.0, 400.0).lh(18.0),
                    )
                    .key("agent-description-input")
                    .label("Agent description")
                    .placeholder("Short description shown in the agent list", p.text_faint)
                    .disabled(!editable)
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .min_h(70.0)
                    .px(9.0)
                    .py(7.0)
                    .fill(Color::TRANSPARENT)
                    .border(0.0, Color::TRANSPARENT)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.agent_description_draft),
                )
                .scroll_bar_styled(avatar_scroll_bar(p)),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(format!(
                        "{char_count} characters · Shown in the agent list."
                    ))
                    .key("agent-description-count")
                    .font(SMALL)
                    .color(p.text_faint)
                    .grow(1.0),
                )
                .child(if dirty {
                    text("Unsaved changes")
                        .key("agent-description-dirty")
                        .font(SMALL_STRONG)
                        .color(p.warning)
                } else {
                    text("").font(SMALL).color(p.text_faint)
                })
                .child(agent_action_button(
                    "agent-description-cancel",
                    "Cancel",
                    dirty && editable,
                    p,
                    |s| s.cancel_agent_description(),
                ))
                .child(agent_action_button(
                    "agent-description-save",
                    if busy {
                        "Saving…"
                    } else {
                        "Save description"
                    },
                    dirty && editable,
                    p,
                    |s| s.save_agent_description(),
                )),
        )
}

struct CapabilityFooter<'a> {
    dirty: bool,
    busy: bool,
    editable: bool,
    status: String,
    save_key: &'a str,
    cancel_key: &'a str,
    save_label: &'a str,
}

fn agent_capability_footer(
    footer: CapabilityFooter<'_>,
    p: &Palette,
    on_save: impl Fn(&mut State) + 'static,
    on_cancel: impl Fn(&mut State) + 'static,
) -> El {
    let enabled = footer.dirty && footer.editable;
    let dirty_key = format!(
        "{}-dirty",
        footer
            .save_key
            .strip_suffix("-save")
            .unwrap_or(footer.save_key)
    );
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .pt(10.0)
        .child(if footer.dirty {
            text("Unsaved changes")
                .key(dirty_key)
                .font(SMALL_STRONG)
                .color(p.warning)
        } else {
            text(footer.status).font(SMALL).color(p.text_faint)
        })
        .child(el().grow(1.0))
        .child(agent_action_button(
            footer.cancel_key,
            "Cancel",
            enabled,
            p,
            on_cancel,
        ))
        .child(agent_action_button(
            footer.save_key,
            if footer.busy {
                "Saving…"
            } else {
                footer.save_label
            },
            enabled,
            p,
            on_save,
        ))
}

fn agent_config_editor(state: &State, section: crate::state::AgentSection, p: &Palette) -> El {
    let loading = state.agent_config_loading;
    let busy = state.agent_config_busy;
    let editable = !loading && !busy;
    let intro = match section {
        crate::state::AgentSection::Chat => {
            "Conversation defaults for new chats with this agent: personality, timezone and how reasoning or images are handled."
        }
        crate::state::AgentSection::Memory => {
            "What this agent remembers between chats and how long conversations are compressed to fit the context window."
        }
        crate::state::AgentSection::Workspace => {
            "Repository discovery, the default working directory, shell environment and file read limits for this agent."
        }
        crate::state::AgentSection::Limits => {
            "Retries, timeouts, execution backend and output limits used while this agent runs."
        }
        crate::state::AgentSection::Safety => {
            "Approval policy, command allowlist, secret redaction and workspace checkpoints for this agent."
        }
        _ => "Agent configuration.",
    };
    let available: Vec<&agent_config::FieldSpec> = agent_config::section_fields(section)
        .iter()
        .filter(|spec| state.agent_config_values.contains_key(spec.key))
        .collect();
    let mut body = col().key("agent-config-section").w_full().gap(0.0).child(
        text(intro)
            .key("agent-config-intro")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted)
            .pb(8.0),
    );
    if loading {
        body = body.child(
            text("Loading agent configuration…")
                .key("agent-config-loading")
                .font(SMALL)
                .color(p.text_faint)
                .py(10.0),
        );
    } else if available.is_empty() {
        body = body.child(
            text("No configuration fields were reported for this section by the gateway.")
                .key("agent-config-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .py(10.0),
        );
    } else {
        for (index, spec) in available.iter().enumerate() {
            if index > 0 {
                body = body.child(
                    row()
                        .w_full()
                        .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
                );
            }
            let schema = state.agent_config_schema.get(spec.key);
            let kind = agent_config::effective_kind(spec, schema);
            let description = agent_config::effective_description(spec, schema);
            let widget_key = agent_config::field_widget_key(spec.key);
            let mut dropdown: Option<El> = None;
            let control: El = match kind {
                FieldKind::Bool => {
                    let current = agent_config::value_bool(state.agent_config_drafts.get(spec.key));
                    let key_owned = spec.key.to_owned();
                    let mut button = row()
                        .key(widget_key.clone())
                        .role("button")
                        .label(format!(
                            "{}: {}",
                            spec.label,
                            if current { "on" } else { "off" }
                        ))
                        .checked(current)
                        .focusable(editable)
                        .press_on_return()
                        .items_center()
                        .h(28.0)
                        .px(2.0)
                        .radius(7.0)
                        .fill(Color::TRANSPARENT)
                        .child(toggle_track(current, p));
                    if editable {
                        button = button
                            .hover_fill(p.hover)
                            .press_fill(p.selected)
                            .on_press(move |s: &mut State| s.toggle_agent_config_bool(&key_owned));
                    } else {
                        button = button.disabled(true);
                    }
                    button
                }
                FieldKind::Select => {
                    let current =
                        agent_config::value_string(state.agent_config_drafts.get(spec.key));
                    let display = if current.is_empty() {
                        "Default".to_owned()
                    } else {
                        current.clone()
                    };
                    let open = state.agent_config_select_open.as_deref() == Some(spec.key);
                    let key_toggle = spec.key.to_owned();
                    let mut button = row()
                        .key(format!("{widget_key}-select"))
                        .role("button")
                        .label(format!("{}: {display}", spec.label))
                        .checked(open)
                        .focusable(editable)
                        .press_on_return()
                        .h(32.0)
                        .px(10.0)
                        .items_center()
                        .gap(8.0)
                        .radius(8.0)
                        .fill(p.panel_alt)
                        .border(1.0, p.border_soft)
                        .child(text(display).font(SMALL_STRONG).color(p.text))
                        .child(
                            text(if open { "▴" } else { "▾" })
                                .font(SMALL)
                                .color(p.text_faint),
                        );
                    if editable {
                        button = button.hover_fill(p.hover).press_fill(p.selected).on_press(
                            move |s: &mut State| s.toggle_agent_config_select(&key_toggle),
                        );
                    } else {
                        button = button.disabled(true);
                    }
                    if open {
                        let options = agent_config::effective_options(spec, schema);
                        let query = state.agent_config_select_search.text.trim().to_lowercase();
                        let mut list = col().key(format!("{widget_key}-options")).w_full().gap(2.0);
                        let mut shown = 0usize;
                        for (option_index, option) in options.iter().enumerate() {
                            if !query.is_empty() && !option.to_lowercase().contains(&query) {
                                continue;
                            }
                            shown += 1;
                            let selected = option == &current;
                            let option_label = if option.is_empty() {
                                "(empty / default)".to_owned()
                            } else {
                                option.clone()
                            };
                            let key_option = spec.key.to_owned();
                            let value_option = option.clone();
                            let mut option_row = row()
                                .key(format!("{widget_key}-option-{option_index}"))
                                .role("button")
                                .label(option_label.clone())
                                .checked(selected)
                                .focusable(editable)
                                .press_on_return()
                                .w_full()
                                .items_center()
                                .gap(8.0)
                                .h(30.0)
                                .px(8.0)
                                .radius(6.0)
                                .fill(if selected {
                                    p.accent_soft
                                } else {
                                    Color::TRANSPARENT
                                })
                                .child(text(option_label).font(SMALL).color(if selected {
                                    p.accent
                                } else {
                                    p.text
                                }))
                                .child(el().grow(1.0))
                                .child(if selected {
                                    text("✓").font(SMALL_STRONG).color(p.accent)
                                } else {
                                    text("").font(SMALL).color(p.text_faint)
                                });
                            if editable {
                                option_row = option_row
                                    .hover_fill(p.hover)
                                    .press_fill(p.selected)
                                    .on_press(move |s: &mut State| {
                                        s.set_agent_config_option(&key_option, &value_option)
                                    });
                            } else {
                                option_row = option_row.disabled(true);
                            }
                            list = list.child(option_row);
                        }
                        if shown == 0 {
                            list = list.child(
                                text("No matching options")
                                    .font(SMALL)
                                    .color(p.text_faint)
                                    .px(8.0)
                                    .py(6.0),
                            );
                        }
                        let mut panel = col()
                            .key(format!("{widget_key}-menu"))
                            .w_full()
                            .gap(4.0)
                            .px(8.0)
                            .py(6.0)
                            .radius(8.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft);
                        if options.len() > 4 {
                            panel = panel.child(
                                row()
                                    .w_full()
                                    .items_center()
                                    .gap(6.0)
                                    .h(28.0)
                                    .px(6.0)
                                    .radius(6.0)
                                    .fill(p.panel)
                                    .border(1.0, p.border_soft)
                                    .child(
                                        text_input(
                                            &state.agent_config_select_search,
                                            TextStyle::new(12.0, 400.0).lh(16.0),
                                        )
                                        .key(format!("{widget_key}-filter"))
                                        .label("Filter options")
                                        .placeholder("Filter options", p.text_faint)
                                        .single_line()
                                        .disabled(!editable)
                                        .color(p.text)
                                        .selection_color(p.selection)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .h(22.0)
                                        .px(0.0)
                                        .py(3.0)
                                        .fill(Color::TRANSPARENT)
                                        .border(0.0, Color::TRANSPARENT)
                                        .focus_border(p.accent)
                                        .on_edit(|s: &mut State| &mut s.agent_config_select_search),
                                    ),
                            );
                        }
                        let list_height = (shown.clamp(1, 7) as f32) * 30.0 + 4.0;
                        panel = panel.child(
                            col()
                                .key(format!("{widget_key}-option-scroll"))
                                .w_full()
                                .h(list_height)
                                .scroll(ScrollSpec {
                                    stick_bottom: false,
                                })
                                .child(list)
                                .scroll_bar_styled(avatar_scroll_bar(p)),
                        );
                        dropdown = Some(panel);
                    }
                    button
                }
                FieldKind::Number | FieldKind::String | FieldKind::Text | FieldKind::List => {
                    let empty = TextEdit::new("");
                    let draft = state.agent_config_text.get(spec.key).unwrap_or(&empty);
                    let multiline = matches!(kind, FieldKind::Text | FieldKind::List);
                    let edit_key = spec.key.to_owned();
                    let input = text_input(draft, TextStyle::new(13.0, 400.0).lh(18.0))
                        .key(format!("{widget_key}-input"))
                        .label(spec.label)
                        .placeholder(
                            if multiline {
                                "One item per line"
                            } else if kind == FieldKind::Number {
                                "0"
                            } else {
                                "Not set"
                            },
                            p.text_faint,
                        )
                        .disabled(!editable)
                        .color(p.text)
                        .selection_color(p.selection)
                        .on_edit(move |s: &mut State| {
                            s.agent_config_text
                                .entry(edit_key.clone())
                                .or_insert_with(|| TextEdit::new(""))
                        });
                    if multiline {
                        col()
                            .key(format!("{widget_key}-scroll"))
                            .w(320.0)
                            .h(104.0)
                            .radius(8.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft)
                            .scroll(ScrollSpec {
                                stick_bottom: false,
                            })
                            .child(
                                input
                                    .w_full()
                                    .min_h(100.0)
                                    .px(9.0)
                                    .py(7.0)
                                    .fill(Color::TRANSPARENT)
                                    .border(0.0, Color::TRANSPARENT)
                                    .focus_border(p.accent),
                            )
                            .scroll_bar_styled(avatar_scroll_bar(p))
                    } else {
                        input
                            .single_line()
                            .w(260.0)
                            .h(32.0)
                            .px(9.0)
                            .py(6.0)
                            .radius(8.0)
                            .fill(p.panel_alt)
                            .border(1.0, p.border_soft)
                            .focus_border(p.accent)
                    }
                }
            };
            let mut field = col()
                .key(format!("agent-config-field-{}", spec.key.replace('.', "-")))
                .w_full()
                .gap(6.0)
                .py(13.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(24.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(3.0)
                                .child(text(spec.label).font(BODY_STRONG).color(p.text))
                                .child(
                                    text(description)
                                        .w_full()
                                        .wrap()
                                        .font(SMALL)
                                        .color(p.text_muted),
                                ),
                        )
                        .child(control),
                );
            if let Some(dropdown) = dropdown {
                field = field.child(dropdown);
            }
            body = body.child(field);
        }
        let dirty = state.agent_config_dirty();
        body = body
            .child(
                row()
                    .w_full()
                    .pt(4.0)
                    .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
            )
            .child(agent_capability_footer(
                CapabilityFooter {
                    dirty,
                    busy,
                    editable: !loading && !busy,
                    status: format!(
                        "{} fields · Stored in this agent's config.yaml",
                        available.len()
                    ),
                    save_key: "agent-config-save",
                    cancel_key: "agent-config-cancel",
                    save_label: "Save changes",
                },
                p,
                |s| s.save_agent_config(),
                |s| s.cancel_agent_config(),
            ));
    }
    body
}

fn agent_skills_editor(state: &State, p: &Palette) -> El {
    let loading = state.agent_describe_loading;
    let busy = state.agent_capabilities_busy;
    let editable = !loading && !busy;
    let skills = state
        .agent_describe
        .as_ref()
        .map(|desc| desc.skills.clone())
        .unwrap_or_default();
    let mut body = col().key("agent-skills").w_full().gap(0.0).child(
        text("Enable or disable skills installed in this agent's profile. Disabled skill names are saved to this agent's config.yaml.")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted)
            .pb(8.0),
    );
    if loading {
        body = body.child(
            text("Loading skills…")
                .key("agent-skills-loading")
                .font(SMALL)
                .color(p.text_faint)
                .py(8.0),
        );
    } else if skills.is_empty() {
        body = body.child(
            text("No skills are installed in this agent's profile.")
                .key("agent-skills-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .py(8.0),
        );
    } else {
        for (index, skill) in skills.iter().enumerate() {
            if index > 0 {
                body = body.child(
                    row()
                        .w_full()
                        .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
                );
            }
            let enabled_now = !state.agent_disabled_skills_draft.contains(&skill.name);
            let mut row_el = row()
                .key(format!("agent-skill-{index}"))
                .role("button")
                .label(format!(
                    "{}: {}",
                    skill.name,
                    if enabled_now { "enabled" } else { "disabled" }
                ))
                .checked(enabled_now)
                .focusable(editable)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(20.0)
                .py(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(skill.name.clone()).font(BODY_STRONG).color(p.text))
                        .child(
                            text(if enabled_now {
                                "Installed and available to this agent."
                            } else {
                                "Installed but disabled for this agent."
                            })
                            .font(SMALL)
                            .color(p.text_muted),
                        ),
                )
                .child(toggle_track(enabled_now, p));
            if editable {
                row_el = row_el
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.toggle_agent_skill(index));
            } else {
                row_el = row_el.disabled(true);
            }
            body = body.child(row_el);
        }
    }
    let dirty = state.agent_skills_dirty();
    body = body
        .child(
            row()
                .w_full()
                .pt(4.0)
                .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
        )
        .child(agent_capability_footer(
            CapabilityFooter {
                dirty,
                busy,
                editable: !loading && !busy,
                status: format!("{} installed skills", skills.len()),
                save_key: "agent-skills-save",
                cancel_key: "agent-skills-cancel",
                save_label: "Save skills",
            },
            p,
            |s| s.save_agent_skills(),
            |s| s.cancel_agent_skills(),
        ));
    body
}

fn agent_toolsets_editor(state: &State, p: &Palette) -> El {
    let loading = state.agent_describe_loading;
    let busy = state.agent_capabilities_busy;
    let editable = !loading && !busy;
    let pinned = state.agent_toolsets_pinned_draft;
    let toolsets = state
        .agent_describe
        .as_ref()
        .map(|desc| desc.toolsets.clone())
        .unwrap_or_default();
    let mut body = col()
        .key("agent-toolsets")
        .w_full()
        .gap(0.0)
        .child(
            text("Choose which toolsets this agent can use. Turning any tool on or off pins an explicit selection; resetting clears the pin so the platform default applies again.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .pb(6.0),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .pb(8.0)
                .child(
                    text(if pinned {
                        "Custom selection (pinned)"
                    } else {
                        "Using the platform default selection"
                    })
                    .key("agent-toolsets-mode")
                    .font(SMALL_STRONG)
                    .color(if state.agent_toolsets_dirty() {
                        p.warning
                    } else {
                        p.text_muted
                    })
                    .grow(1.0),
                )
                .child(agent_action_button(
                    "agent-toolsets-reset-default",
                    "Use platform default",
                    pinned && editable,
                    p,
                    |s| s.reset_agent_toolsets_to_default(),
                )),
        );
    if loading {
        body = body.child(
            text("Loading toolsets…")
                .key("agent-toolsets-loading")
                .font(SMALL)
                .color(p.text_faint)
                .py(8.0),
        );
    } else if toolsets.is_empty() {
        body = body.child(
            text("No configurable toolsets were reported for this agent.")
                .key("agent-toolsets-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .py(8.0),
        );
    } else {
        for (index, toolset) in toolsets.iter().enumerate() {
            if index > 0 {
                body = body.child(
                    row()
                        .w_full()
                        .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
                );
            }
            let enabled_now = state.effective_toolset_enabled(index);
            let title = if toolset.label.trim().is_empty() {
                toolset.name.clone()
            } else {
                toolset.label.clone()
            };
            let detail = if toolset.description.trim().is_empty() {
                format!("{} · {} tools", toolset.name, toolset.tool_count)
            } else {
                format!(
                    "{} · {} · {} tools",
                    toolset.name,
                    toolset.description.trim(),
                    toolset.tool_count
                )
            };
            let mut row_el = row()
                .key(format!("agent-toolset-{index}"))
                .role("button")
                .label(format!(
                    "{title}: {}",
                    if enabled_now { "enabled" } else { "disabled" }
                ))
                .checked(enabled_now)
                .focusable(editable)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(20.0)
                .py(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(title).font(BODY_STRONG).color(p.text))
                        .child(text(detail).w_full().wrap().font(SMALL).color(p.text_muted)),
                )
                .child(toggle_track(enabled_now, p));
            if editable {
                row_el = row_el
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.toggle_agent_toolset(index));
            } else {
                row_el = row_el.disabled(true);
            }
            body = body.child(row_el);
        }
    }
    let dirty = state.agent_toolsets_dirty();
    body = body
        .child(
            row()
                .w_full()
                .pt(4.0)
                .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
        )
        .child(agent_capability_footer(
            CapabilityFooter {
                dirty,
                busy,
                editable: !loading && !busy,
                status: format!("{} configurable toolsets", toolsets.len()),
                save_key: "agent-toolsets-save",
                cancel_key: "agent-toolsets-cancel",
                save_label: "Save toolsets",
            },
            p,
            |s| s.save_agent_toolsets(),
            |s| s.cancel_agent_toolsets(),
        ));
    body
}

fn agent_mcp_editor(state: &State, p: &Palette) -> El {
    let loading = state.agent_describe_loading;
    let busy = state.agent_capabilities_busy;
    let editable = !loading && !busy;
    let servers = state
        .agent_describe
        .as_ref()
        .map(|desc| desc.mcp_servers.clone())
        .unwrap_or_default();
    let mut body = col().key("agent-mcp").w_full().gap(0.0).child(
        text("Enable or disable the MCP servers configured in this agent's config.yaml. Server definitions and credentials stay in the config; this only toggles which servers run for this agent.")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.text_muted)
            .pb(8.0),
    );
    if loading {
        body = body.child(
            text("Loading MCP servers…")
                .key("agent-mcp-loading")
                .font(SMALL)
                .color(p.text_faint)
                .py(8.0),
        );
    } else if servers.is_empty() {
        body = body.child(
            text("No MCP servers are configured for this agent.")
                .key("agent-mcp-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .py(8.0),
        );
    } else {
        for (index, server) in servers.iter().enumerate() {
            if index > 0 {
                body = body.child(
                    row()
                        .w_full()
                        .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
                );
            }
            let enabled_now = state.agent_mcp_enabled_draft.contains(&server.name);
            let transport = if server.transport.trim().is_empty() {
                "unknown transport".to_owned()
            } else {
                format!("{} transport", server.transport.trim())
            };
            let mut row_el = row()
                .key(format!("agent-mcp-{index}"))
                .role("button")
                .label(format!(
                    "{}: {}",
                    server.name,
                    if enabled_now { "enabled" } else { "disabled" }
                ))
                .checked(enabled_now)
                .focusable(editable)
                .press_on_return()
                .w_full()
                .items_center()
                .gap(20.0)
                .py(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(server.name.clone()).font(BODY_STRONG).color(p.text))
                        .child(
                            text(transport)
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.text_muted),
                        ),
                )
                .child(toggle_track(enabled_now, p));
            if editable {
                row_el = row_el
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.toggle_agent_mcp(index));
            } else {
                row_el = row_el.disabled(true);
            }
            body = body.child(row_el);
        }
    }
    let dirty = state.agent_mcp_dirty();
    body = body
        .child(
            row()
                .w_full()
                .pt(4.0)
                .child(el().grow(1.0).h(1.0).fill(p.border_soft)),
        )
        .child(agent_capability_footer(
            CapabilityFooter {
                dirty,
                busy,
                editable: !loading && !busy,
                status: format!("{} configured MCP servers", servers.len()),
                save_key: "agent-mcp-save",
                cancel_key: "agent-mcp-cancel",
                save_label: "Save MCP servers",
            },
            p,
            |s| s.save_agent_mcp(),
            |s| s.cancel_agent_mcp(),
        ));
    body
}

fn agent_dialog_card(key: &str, title: &str, subtitle: &str, p: &Palette) -> El {
    col()
        .key(key)
        .w_full()
        .gap(10.0)
        .px(14.0)
        .py(14.0)
        .radius(12.0)
        .fill(p.panel_alt)
        .border(1.0, p.border)
        .child(text(title).font(H2).color(p.text))
        .child(
            text(subtitle)
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
}

fn agent_create_dialog(state: &State, p: &Palette) -> El {
    let busy = state.agent_manage_busy;
    let duplicate = state.agent_dialog_target.is_some();
    let title = if duplicate {
        "Duplicate agent"
    } else {
        "New agent"
    };
    let subtitle = if duplicate {
        "Create a new agent with its own folder. Choose what the copy starts from."
    } else {
        "Give the agent a canonical name and optionally start from another agent's profile."
    };
    // Show the reason only once something was typed; the submit button stays disabled while
    // the name is empty or invalid.
    let name_error = if state.agent_dialog_name.text.trim().is_empty() {
        None
    } else {
        state.agent_create_name_error()
    };
    let can_submit = !busy && state.agent_create_name_error().is_none();
    let mut choices = row()
        .key("agent-clone-sources")
        .w_full()
        .items_center()
        .gap(6.0)
        .flex_wrap()
        .child(agent_toggle_button(
            "agent-clone-source-none",
            "Fresh profile",
            state.agent_dialog_clone_from.is_none(),
            !busy,
            p,
            |s| s.select_agent_clone_source(None),
        ));
    for (index, profile) in state.profiles.iter().enumerate() {
        let selected = state.agent_dialog_clone_from.as_deref() == Some(profile.name.as_str());
        let label = format!("Clone {}", profile_label_for(profile));
        let name = profile.name.clone();
        choices = choices.child(agent_toggle_button(
            &format!("agent-clone-source-{index}"),
            &label,
            selected,
            !busy,
            p,
            move |s| s.select_agent_clone_source(Some(&name)),
        ));
    }
    agent_dialog_card("agent-create-dialog", title, subtitle, p)
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("NAME").font(SMALL_STRONG).color(p.text_faint))
                .child(
                    text_input(
                        &state.agent_dialog_name,
                        TextStyle::new(13.0, 400.0).lh(18.0),
                    )
                    .key("agent-create-name")
                    .label("New agent name")
                    .placeholder("my-agent", p.text_faint)
                    .single_line()
                    .disabled(busy)
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(34.0)
                    .px(9.0)
                    .py(7.0)
                    .radius(8.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.agent_dialog_name)
                    .on_submit(|s: &mut State, _| s.submit_agent_dialog()),
                )
                .child(
                    text("Lowercase letters, digits, `-` or `_` (1-64, starting with a letter or digit).")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                )
                .children(name_error.map(|message| {
                    text(message)
                        .key("agent-create-name-error")
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger)
                })),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("CLONE FROM").font(SMALL_STRONG).color(p.text_faint))
                .child(choices)
                .child(
                    text("Copies the source agent's skills and configuration into the new agent.")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    text("SOUL.md (OPTIONAL)")
                        .font(SMALL_STRONG)
                        .color(p.text_faint),
                )
                .child(
                    col()
                        .key("agent-create-soul-scroll")
                        .w_full()
                        .h(82.0)
                        .radius(8.0)
                        .fill(p.panel)
                        .border(1.0, p.border_soft)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(
                            text_input(
                                &state.agent_dialog_soul,
                                TextStyle::new(13.0, 400.0).lh(18.0),
                            )
                            .key("agent-create-soul")
                            .label("Initial SOUL.md instructions")
                            .placeholder("Initial persona and instructions (optional)", p.text_faint)
                            .disabled(busy)
                            .color(p.text)
                            .selection_color(p.selection)
                            .w_full()
                            .min_h(78.0)
                            .px(9.0)
                            .py(7.0)
                            .fill(Color::TRANSPARENT)
                            .border(0.0, Color::TRANSPARENT)
                            .focus_border(p.accent)
                            .on_edit(|s: &mut State| &mut s.agent_dialog_soul),
                        )
                        .scroll_bar_styled(avatar_scroll_bar(p)),
                )
                .child(
                    text("Optional. Older gateways receive it right after profile creation.")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(button(
                    "agent-create-submit",
                    if busy {
                        "Creating…"
                    } else if duplicate {
                        "Duplicate agent"
                    } else {
                        "Create agent"
                    },
                    p,
                    ButtonKind::Primary,
                    can_submit,
                    |s| s.submit_agent_dialog(),
                ))
                .child(button(
                    "agent-create-cancel",
                    "Cancel",
                    p,
                    ButtonKind::Secondary,
                    !busy,
                    |s| s.cancel_agent_dialog(),
                )),
        )
}

fn agent_rename_dialog(state: &State, p: &Palette) -> El {
    let busy = state.agent_manage_busy;
    let target = state
        .agent_dialog_target
        .as_deref()
        .and_then(|name| state.profiles.iter().find(|row| row.name == name));
    let is_default = target.is_some_and(|row| row.is_default);
    let current = target.map(profile_label_for).unwrap_or_default();
    let title = if is_default {
        "Rename default agent"
    } else {
        "Rename agent"
    };
    let subtitle = if is_default {
        format!(
            "The canonical id stays `default`. This changes only the presentation name shown for {current}."
        )
    } else {
        format!(
            "This moves {current}'s profile folder to the new canonical name. Sessions and the current selection follow the rename."
        )
    };
    let typed = state.agent_dialog_name.text.trim();
    let rename_name_ok = if is_default {
        !typed.is_empty()
    } else {
        crate::state::is_valid_profile_name(typed)
    };
    agent_dialog_card("agent-rename-dialog", title, &subtitle, p)
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(
                    text(if is_default { "DISPLAY NAME" } else { "NEW NAME" })
                        .font(SMALL_STRONG)
                        .color(p.text_faint),
                )
                .child(
                    text_input(
                        &state.agent_dialog_name,
                        TextStyle::new(13.0, 400.0).lh(18.0),
                    )
                    .key("agent-rename-input")
                    .label("Agent name")
                    .placeholder("agent-name", p.text_faint)
                    .single_line()
                    .disabled(busy)
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(34.0)
                    .px(9.0)
                    .py(7.0)
                    .radius(8.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.agent_dialog_name)
                    .on_submit(|s: &mut State, _| s.submit_agent_dialog()),
                )
                .child(
                    text(if is_default {
                        "Any non-empty display name is allowed; the canonical id remains `default`."
                    } else {
                        "Lowercase letters, digits, `-` or `_`; 1-64 characters, starting with a letter or digit."
                    })
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(button(
                    "agent-rename-submit",
                    if busy { "Saving…" } else { "Save name" },
                    p,
                    ButtonKind::Primary,
                    // Disabled for an empty or invalid name, with the same rules as submit.
                    !busy && rename_name_ok,
                    |s| s.submit_agent_dialog(),
                ))
                .child(button(
                    "agent-rename-cancel",
                    "Cancel",
                    p,
                    ButtonKind::Secondary,
                    !busy,
                    |s| s.cancel_agent_dialog(),
                )),
        )
}

fn agent_delete_dialog(state: &State, p: &Palette) -> El {
    let busy = state.agent_manage_busy;
    let can_delete = !busy && state.agent_delete_target_is_deletable();
    let label = state
        .agent_dialog_target
        .as_deref()
        .and_then(|name| state.profiles.iter().find(|row| row.name == name))
        .map(profile_label_for)
        .unwrap_or_else(|| "this agent".to_owned());
    let subtitle = format!(
        "Delete {label}? Its profile folder, skills and saved instructions are removed from the gateway. This cannot be undone."
    );
    agent_dialog_card(
        "agent-delete-dialog",
        &format!("Delete {label}?"),
        &subtitle,
        p,
    )
    .child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(button(
                "agent-delete-submit",
                if busy { "Deleting…" } else { "Delete agent" },
                p,
                ButtonKind::Danger,
                can_delete,
                |s| s.submit_agent_dialog(),
            ))
            .child(button(
                "agent-delete-cancel",
                "Cancel",
                p,
                ButtonKind::Secondary,
                !busy,
                |s| s.cancel_agent_dialog(),
            )),
    )
}

fn agent_instructions_editor(state: &State, p: &Palette) -> El {
    let loading = state.agent_describe_loading;
    let busy = state.agent_soul_busy;
    let dirty = state.agent_soul_dirty();
    let editable = !loading && !busy;
    let char_count = state.agent_soul_draft.text.chars().count();
    let mut footer = row()
        .key("agent-soul-footer")
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(format!("{char_count} characters"))
                .key("agent-soul-count")
                .font(SMALL)
                .color(p.text_faint)
                .grow(1.0),
        );
    if dirty {
        footer = footer.child(
            text("Unsaved changes")
                .key("agent-soul-dirty")
                .font(SMALL_STRONG)
                .color(p.warning),
        );
    }
    footer = footer
        .child(agent_action_button(
            "agent-soul-cancel",
            "Cancel",
            dirty && !busy && !loading,
            p,
            |s| s.cancel_agent_soul(),
        ))
        .child(agent_action_button(
            "agent-soul-save",
            if busy {
                "Saving…"
            } else {
                "Save instructions"
            },
            dirty && !busy && !loading,
            p,
            |s| s.save_agent_soul(),
        ));
    col()
        .key("agent-instructions")
        .w_full()
        .gap(8.0)
        .child(
            text("SOUL.md")
                .font(SMALL_STRONG)
                .color(p.text_faint),
        )
        .child(
            text("Defines this agent's persona, goals and operating rules. The gateway writes it to the agent's SOUL.md and reuses it as the system prompt for this profile.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            col()
                .key("agent-soul-scroll")
                .w_full()
                .h(260.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    text_input(
                        &state.agent_soul_draft,
                        TextStyle::new(13.0, 400.0).lh(19.0),
                    )
                    .key("agent-soul-input")
                    .label("SOUL.md instructions")
                    .placeholder("Describe who this agent is and how it should work…", p.text_faint)
                    .disabled(!editable)
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .min_h(252.0)
                    .px(10.0)
                    .py(9.0)
                    .fill(Color::TRANSPARENT)
                    .border(0.0, Color::TRANSPARENT)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.agent_soul_draft),
                )
                .scroll_bar_styled(avatar_scroll_bar(p)),
        )
        .child(if loading {
            text("Loading instructions…")
                .key("agent-soul-loading")
                .font(SMALL)
                .color(p.text_faint)
        } else {
            text("Saved to the selected profile only. Other agents keep their own instructions.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint)
        })
        .child(footer)
}

fn agent_model_editor(state: &State, profile: &ProfileRow, p: &Palette) -> El {
    let (current_provider, current_model) = if state.agent_describe_for.as_deref()
        == Some(profile.name.as_str())
        && let Some(describe) = &state.agent_describe
    {
        (
            describe.model.provider.clone(),
            describe.model.default.clone(),
        )
    } else {
        (
            profile.provider.clone().unwrap_or_default(),
            profile.model.clone().unwrap_or_default(),
        )
    };
    let provider_label = |slug: &str| {
        state
            .agent_model_providers
            .iter()
            .find(|provider| provider.slug == slug)
            .map(|provider| {
                if provider.name.trim().is_empty() {
                    provider.slug.clone()
                } else {
                    provider.name.clone()
                }
            })
            .unwrap_or_else(|| slug.to_owned())
    };
    let current_label = if current_model.trim().is_empty() {
        "Inherits the gateway default model.".to_owned()
    } else if current_provider.trim().is_empty() {
        current_model.clone()
    } else {
        format!("{} · {}", provider_label(&current_provider), current_model)
    };
    let busy = state.agent_model_busy;
    let mut section = col()
        .key("agent-model")
        .w_full()
        .gap(10.0)
        .child(text("DEFAULT MODEL").font(SMALL_STRONG).color(p.text_faint))
        .child(
            text("Pin the provider and model new chats with this agent start on. Existing sessions keep their own selection until changed.")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            col()
                .key("agent-model-current")
                .w_full()
                .gap(3.0)
                .px(10.0)
                .py(8.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft)
                .child(
                    text("Current default")
                        .font(SMALL_STRONG)
                        .color(p.text_faint),
                )
                .child(text(current_label).font(BODY).color(p.text)),
        );
    if let Some(pending) = state
        .pending_agent_model_confirmation
        .as_ref()
        .filter(|pending| pending.profile == profile.name)
    {
        section = section.child(
            col()
                .key("agent-model-confirm-card")
                .w_full()
                .gap(8.0)
                .px(12.0)
                .py(10.0)
                .radius(10.0)
                .fill(p.accent_soft)
                .border(1.0, p.accent)
                .child(
                    text(format!(
                        "Confirm pin to {} · {}",
                        pending.provider_label, pending.model
                    ))
                    .font(BODY_STRONG)
                    .color(p.text),
                )
                .child(
                    text(pending.message.clone())
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted),
                )
                .child(
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(agent_action_button(
                            "agent-model-confirm-yes",
                            "Pin model",
                            !busy,
                            p,
                            |s| s.confirm_agent_model_pin(),
                        ))
                        .child(agent_action_button(
                            "agent-model-confirm-no",
                            "Cancel",
                            !busy,
                            p,
                            |s| s.cancel_agent_model_pin(),
                        )),
                ),
        );
    }
    if state.agent_model_loading {
        section = section.child(
            text("Loading available models…")
                .key("agent-model-loading")
                .font(SMALL)
                .color(p.text_faint),
        );
    } else if state.agent_model_providers.is_empty() {
        section = section.child(
            text("No model catalog was reported for this agent. Configure a provider on the gateway or retry.")
                .key("agent-model-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .px(10.0)
                .py(10.0)
                .radius(9.0)
                .fill(p.panel_alt)
                .border(1.0, p.border_soft),
        );
    }
    for (provider_index, provider) in state.agent_model_providers.iter().enumerate() {
        let label = if provider.name.trim().is_empty() {
            provider.slug.clone()
        } else {
            provider.name.clone()
        };
        let mut card = col()
            .key(format!("agent-model-provider-{provider_index}"))
            .w_full()
            .gap(6.0)
            .px(10.0)
            .py(9.0)
            .radius(10.0)
            .fill(p.panel_alt)
            .border(1.0, p.border_soft)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(text(label.clone()).font(SMALL_STRONG).color(p.text))
                    .child(text(provider.slug.clone()).font(SMALL).color(p.text_faint))
                    .child(el().grow(1.0)),
            );
        if provider.authenticated == Some(false)
            || provider
                .warning
                .as_deref()
                .is_some_and(|warning| !warning.trim().is_empty())
        {
            let warning = provider
                .warning
                .clone()
                .filter(|warning| !warning.trim().is_empty())
                .unwrap_or_else(|| "Provider is not signed in.".to_owned());
            card = card.child(
                text(format!("⚠ {warning}"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.warning),
            );
        }
        let mut models = row().w_full().items_center().gap(6.0).flex_wrap();
        for (model_index, model) in provider.models.iter().enumerate() {
            let selected = current_provider == provider.slug && current_model == *model;
            let slug = provider.slug.clone();
            let model_name = model.clone();
            let enabled = !busy && !selected;
            let mut choice = row()
                .key(format!("agent-model-{provider_index}-{model_index}"))
                .role("button")
                .label(format!("Pin {model} on {label}"))
                .checked(selected)
                .focusable(enabled)
                .press_on_return()
                .h(30.0)
                .px(9.0)
                .items_center()
                .gap(5.0)
                .radius(8.0)
                .fill(if selected { p.accent_soft } else { p.panel_alt })
                .border(1.0, if selected { p.accent } else { p.border_soft })
                .child(text(model.clone()).font(SMALL_STRONG).color(if selected {
                    p.accent
                } else {
                    p.text
                }));
            if selected {
                choice = choice.child(text("✓").font(SMALL_STRONG).color(p.accent));
            }
            if enabled {
                choice = choice
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| s.choose_agent_model(&slug, &model_name));
            } else {
                choice = choice.disabled(true);
            }
            models = models.child(choice);
        }
        if provider.models.is_empty() {
            models = models.child(
                text("No models reported for this provider.")
                    .font(SMALL)
                    .color(p.text_faint),
            );
        }
        card = card.child(models);
        section = section.child(card);
    }
    section
}

fn model_confirm_card(state: &State, p: &Palette) -> El {
    let Some(pending) = &state.pending_model_confirmation else {
        return el();
    };
    let target = format!("{} · {}", pending.provider_label, pending.model);
    col()
        .key("model-confirm-card")
        .w_full()
        .gap(8.0)
        .px(18.0)
        .py(12.0)
        .fill(p.accent_soft)
        .border_sides([1.0, 0.0, 1.0, 0.0], p.accent)
        .child(
            text(format!("Confirm switch to {target}"))
                .font(BODY_STRONG)
                .color(p.text),
        )
        .child(
            text(pending.message.clone())
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    mini_action_button("model-confirm-yes", "Confirm", p)
                        .on_press(|s: &mut State| s.confirm_model_switch()),
                )
                .child(
                    mini_action_button("model-confirm-no", "Cancel", p)
                        .on_press(|s: &mut State| s.cancel_model_confirmation()),
                ),
        )
}

fn cron_field_text(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        let Some(field) = value.get(*key) else {
            continue;
        };
        if let Some(text) = field.as_str() {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        } else if field.is_number() {
            return Some(field.to_string());
        } else if let Some(object) = field.as_object() {
            for nested in ["display", "expr", "cron", "value", "at"] {
                if let Some(text) = object.get(nested).and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Some(text.to_owned());
                    }
                }
            }
            let rendered = field.to_string();
            if !rendered.is_empty() && rendered != "{}" && rendered != "null" {
                return Some(clip(&rendered, 80));
            }
        }
    }
    None
}

fn cron_job_status(job: &Value) -> String {
    let paused = job.get("paused").and_then(Value::as_bool) == Some(true)
        || job
            .get("state")
            .and_then(Value::as_str)
            .is_some_and(|state| state.eq_ignore_ascii_case("paused"));
    if paused {
        return "Paused".to_owned();
    }
    if job.get("enabled").and_then(Value::as_bool) == Some(false) {
        return "Disabled".to_owned();
    }
    let state = job
        .get("state")
        .and_then(Value::as_str)
        .or_else(|| job.get("status").and_then(Value::as_str))
        .map(str::trim)
        .filter(|state| !state.is_empty());
    match state {
        Some(state) => {
            let mut chars = state.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Scheduled".to_owned(),
            }
        }
        None => "Scheduled".to_owned(),
    }
}

fn operations_cron_panel(data: &Value, p: &Palette) -> El {
    let jobs = data
        .get("jobs")
        .or_else(|| data.get("schedule"))
        .or_else(|| data.get("scheduled_tasks"))
        .and_then(Value::as_array);
    let jobs: &[Value] = jobs.map(Vec::as_slice).unwrap_or(&[]);
    let count = data
        .get("count")
        .and_then(Value::as_u64)
        .map(|count| count as usize)
        .unwrap_or(jobs.len())
        .max(jobs.len());
    let mut panel = col()
        .key("cron-panel")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(format!("Schedule · {count} job(s)"))
                .key("cron-summary")
                .font(SMALL_STRONG)
                .color(p.text),
        );
    if jobs.is_empty() {
        return panel.child(
            text("No scheduled tasks.".to_owned())
                .key("cron-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    let mut seen = std::collections::HashSet::new();
    for (index, job) in jobs.iter().enumerate() {
        let raw_id = cron_field_text(job, &["job_id", "id", "name"])
            .unwrap_or_else(|| format!("job-{index}"));
        let mut safe_id: String = raw_id
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                    ch
                } else {
                    '-'
                }
            })
            .collect();
        if safe_id.is_empty() {
            safe_id = format!("job-{index}");
        }
        if !seen.insert(safe_id.clone()) {
            safe_id = format!("{safe_id}-{index}");
        }
        let name =
            cron_field_text(job, &["name", "title", "job_name"]).unwrap_or_else(|| raw_id.clone());
        let schedule = cron_field_text(job, &["schedule", "schedule_display", "cron", "frequency"])
            .unwrap_or_else(|| "—".to_owned());
        let next = cron_field_text(
            job,
            &[
                "next_run_at",
                "next_run",
                "next",
                "next_fire_at",
                "next_run_display",
            ],
        )
        .unwrap_or_else(|| "—".to_owned());
        let last_run = cron_field_text(
            job,
            &[
                "last_run_at",
                "last_run",
                "last_fired_at",
                "last_run_display",
            ],
        )
        .unwrap_or_else(|| "—".to_owned());
        let last_status = cron_field_text(
            job,
            &[
                "last_status",
                "last_result",
                "last_delivery_error",
                "last_error",
            ],
        );
        let status = cron_job_status(job);
        let prompt = cron_field_text(job, &["prompt_preview", "prompt", "description"]);
        let last_line = match last_status {
            Some(last_status) => format!("Last run: {last_run} · {last_status}"),
            None => format!("Last run: {last_run}"),
        };
        let mut card = col()
            .key(format!("cron-job-{safe_id}"))
            .w_full()
            .min_w(0.0)
            .gap(3.0)
            .px(8.0)
            .py(6.0)
            .radius(8.0)
            .fill(p.panel)
            .border(1.0, p.border_soft)
            .child(
                text(name)
                    .key(format!("cron-job-{safe_id}-name"))
                    .font(SMALL_STRONG)
                    .color(p.text),
            )
            .child(
                text(format!("Schedule: {schedule}"))
                    .key(format!("cron-job-{safe_id}-schedule"))
                    .w_full()
                    .wrap()
                    .font(CODE_LABEL)
                    .color(p.text_muted),
            )
            .child(
                text(format!("Next run: {next}"))
                    .key(format!("cron-job-{safe_id}-next"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            )
            .child(
                text(last_line)
                    .key(format!("cron-job-{safe_id}-last"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            )
            .child(
                text(format!("Status: {status}"))
                    .key(format!("cron-job-{safe_id}-status"))
                    .font(SMALL)
                    .color(if status == "Paused" || status == "Disabled" {
                        p.text_faint
                    } else {
                        p.success
                    }),
            );
        if let Some(prompt) = prompt {
            card = card.child(
                text(clip(&prompt, 160))
                    .key(format!("cron-job-{safe_id}-prompt"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
            );
        }
        panel = panel.child(card);
    }
    panel
}

fn usage_billing_row(key: &str, label: &str, value: Option<&str>, p: &Palette) -> El {
    let present = value.is_some();
    row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(8.0)
        .child(
            text(label.to_owned())
                .w(92.0)
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            text(value.unwrap_or("—").to_owned())
                .key(key)
                .grow(1.0)
                .min_w(0.0)
                .wrap()
                .font(SMALL_STRONG)
                .color(if present { p.text } else { p.text_faint })
                .selectable(true),
        )
}

/// Widest a summary card may grow. A card that wraps alone keeps this width instead of filling the row.
const USAGE_BILLING_CARD_MAX_W: f32 = 340.0;

fn usage_billing_card(key: &str, title: &str, rows: Vec<El>, p: &Palette) -> El {
    let mut card = col()
        .key(key)
        .grow(1.0)
        .min_w(200.0)
        .max_w(USAGE_BILLING_CARD_MAX_W)
        .gap(5.0)
        .px(10.0)
        .py(9.0)
        .radius(9.0)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(
            text(title.to_owned())
                .font(SMALL_STRONG)
                .color(p.text)
                .pb(2.0),
        );
    for row_el in rows {
        card = card.child(row_el);
    }
    card
}

fn usage_billing_section_view(
    slug: &str,
    method: &str,
    title: &str,
    section: &crate::state::UsageBillingSectionState,
    p: &Palette,
) -> El {
    let key = format!("usage-billing-section-{slug}");
    let mut card = col()
        .key(&key)
        .w_full()
        .min_w(0.0)
        .gap(3.0)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(format!("{title} · {method}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .font(SMALL_STRONG)
                        .color(p.text),
                )
                .child(match section {
                    crate::state::UsageBillingSectionState::Ready(_) => {
                        text("Available".to_owned())
                            .key(format!("{key}-ready"))
                            .font(SMALL)
                            .color(p.success)
                    }
                    crate::state::UsageBillingSectionState::Unavailable(_) => {
                        text("Unavailable".to_owned())
                            .key(format!("{key}-unavailable-label"))
                            .font(SMALL)
                            .color(p.warning)
                    }
                    crate::state::UsageBillingSectionState::Error(_) => text("Error".to_owned())
                        .key(format!("{key}-error-label"))
                        .font(SMALL)
                        .color(p.danger),
                }),
        );
    match section {
        crate::state::UsageBillingSectionState::Ready(_) => {}
        crate::state::UsageBillingSectionState::Unavailable(reason) => {
            card = card.child(
                text(reason.clone())
                    .key(format!("{key}-unavailable"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.warning),
            );
        }
        crate::state::UsageBillingSectionState::Error(error) => {
            card = card.child(
                text(error.clone())
                    .key(format!("{key}-error"))
                    .role("alert")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger),
            );
        }
    }
    card
}

fn operations_usage_billing_panel(
    sections: &crate::state::UsageBillingSections,
    p: &Palette,
) -> El {
    let summary = crate::state::usage_billing_summary(sections);
    let has_ready = sections.has_ready();
    let has_error = sections.first_error().is_some();
    let mut panel = col()
        .key("usage-billing-panel")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text("Usage & billing summary".to_owned())
                .key("usage-billing-heading")
                .font(SMALL_STRONG)
                .color(p.text),
        );
    if !has_ready {
        if has_error {
            panel = panel.child(
                text("Usage & billing could not be loaded.".to_owned())
                    .key("usage-billing-error")
                    .role("alert")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.danger),
            );
        } else {
            panel = panel.child(
                text("No usage or billing data reported by this gateway.".to_owned())
                    .key("usage-billing-empty")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted),
            );
        }
    } else {
        let tokens = usage_billing_card(
            "usage-billing-card-tokens",
            "Tokens",
            vec![
                usage_billing_row(
                    "usage-billing-input-tokens",
                    "Input tokens",
                    summary.input_tokens.as_deref(),
                    p,
                ),
                usage_billing_row(
                    "usage-billing-output-tokens",
                    "Output tokens",
                    summary.output_tokens.as_deref(),
                    p,
                ),
                usage_billing_row(
                    "usage-billing-total-tokens",
                    "Total tokens",
                    summary.total_tokens.as_deref(),
                    p,
                ),
            ],
            p,
        );
        let cost = usage_billing_card(
            "usage-billing-card-cost",
            "Cost & period",
            vec![
                usage_billing_row(
                    "usage-billing-cost-usd",
                    "Cost (USD)",
                    summary.cost_usd.as_deref(),
                    p,
                ),
                usage_billing_row(
                    "usage-billing-period",
                    "Period",
                    summary.period.as_deref(),
                    p,
                ),
            ],
            p,
        );
        let mut plan_rows = vec![
            usage_billing_row("usage-billing-plan", "Plan", summary.plan.as_deref(), p),
            usage_billing_row(
                "usage-billing-credits-remaining",
                "Credits",
                summary.credits_remaining.as_deref(),
                p,
            ),
            usage_billing_row(
                "usage-billing-renewal",
                "Renewal",
                summary.renewal.as_deref(),
                p,
            ),
        ];
        if summary.subscription_status.is_some() {
            plan_rows.push(usage_billing_row(
                "usage-billing-subscription-status",
                "Status",
                summary.subscription_status.as_deref(),
                p,
            ));
        }
        let plan = usage_billing_card("usage-billing-card-plan", "Plan", plan_rows, p);
        panel = panel.child(
            row()
                .key("usage-billing-cards")
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(8.0)
                .child(tokens)
                .child(cost)
                .child(plan),
        );
    }
    panel = panel
        .child(usage_billing_section_view(
            "usage",
            "usage.summary",
            "Usage",
            &sections.usage,
            p,
        ))
        .child(usage_billing_section_view(
            "billing",
            "billing.status",
            "Billing",
            &sections.billing,
            p,
        ))
        .child(usage_billing_section_view(
            "subscription",
            "subscription.status",
            "Subscription",
            &sections.subscription,
            p,
        ));
    panel
}

fn log_level_color(level: &str, p: &Palette) -> Color {
    match level {
        "debug" => p.text_faint,
        "warn" => p.warning,
        "error" => p.danger,
        "other" => p.text_muted,
        _ => p.accent,
    }
}

/// Webhook endpoints as rows: name, direction, enabled state, event count and last delivery.
/// Secret fields never reach this panel, and the raw JSON below stays as the fallback.
/// Operations → Starmap (HER-196): learned skills and memory chunks as a categorized list, with
/// their links and memory cards. Selecting a row shows its fields; nothing is executed.
fn operations_starmap_panel(state: &State, p: &Palette) -> El {
    let map = state.operations_starmap();
    let skills = map
        .nodes
        .iter()
        .filter(|node| node.kind != "memory")
        .count();
    let mut panel = col()
        .key("starmap-panel")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(format!(
                "Starmap · {skills} skill(s) · {} memory chunk(s) · {} link(s) · {} memory card(s)",
                map.nodes.len() - skills,
                map.links.len(),
                map.memory.len()
            ))
            .key("starmap-summary")
            .font(SMALL_STRONG)
            .color(p.text),
        );
    if map.nodes.len() < map.nodes_total
        || map.links.len() < map.links_total
        || map.memory.len() < map.memory_total
    {
        panel = panel.child(
            text(format!(
                "Showing {} of {} nodes, {} of {} links and {} of {} memory cards.",
                map.nodes.len(),
                map.nodes_total,
                map.links.len(),
                map.links_total,
                map.memory.len(),
                map.memory_total
            ))
            .key("starmap-truncated")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.warning),
        );
    }
    if map.nodes.is_empty() && map.memory.is_empty() {
        return panel.child(
            text("The starmap is empty.")
                .key("starmap-empty")
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    if !map.clusters.is_empty() {
        panel = panel.child(text("Categories").font(SMALL_STRONG).color(p.text_muted));
        for (index, (category, count)) in map.clusters.iter().enumerate() {
            panel = panel.child(
                text(format!("{category}: {count}"))
                    .key(format!("starmap-cluster-{index}"))
                    .font(SMALL)
                    .color(p.text),
            );
        }
    }
    for (index, node) in map.nodes.iter().enumerate() {
        let key = format!("node:{}", node.id);
        let selected = state.operations_starmap_selected.as_deref() == Some(key.as_str());
        let mut meta = Vec::new();
        if !node.kind.is_empty() {
            meta.push(node.kind.clone());
        }
        if !node.category.is_empty() {
            meta.push(node.category.clone());
        }
        if let Some(uses) = node.use_count {
            meta.push(format!("{uses} use(s)"));
        }
        if !node.state.is_empty() {
            meta.push(node.state.clone());
        }
        if node.pinned {
            meta.push("pinned".to_owned());
        }
        let meta = meta.join(" · ");
        let target = key.clone();
        panel = panel.child(
            row()
                .key(format!("starmap-node-{index}"))
                .role("button")
                .label(format!("{}, {meta}", node.label))
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(p.hover)
                .on_press(move |s: &mut State| s.select_operations_starmap_item(&target))
                .child(
                    text(node.label.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL_STRONG)
                        .color(p.text),
                )
                .child(text(meta).font(SMALL).color(p.text_faint)),
        );
    }
    for (index, card) in map.memory.iter().enumerate() {
        let key = format!("memory:{index}");
        let selected = state.operations_starmap_selected.as_deref() == Some(key.as_str());
        let source = if card.source.is_empty() {
            "memory".to_owned()
        } else {
            card.source.clone()
        };
        panel = panel.child(
            row()
                .key(format!("starmap-memory-{index}"))
                .role("button")
                .label(format!("{}, {source}", card.title))
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(p.hover)
                .on_press(move |s: &mut State| s.select_operations_starmap_item(&key))
                .child(
                    text(card.title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL_STRONG)
                        .color(p.text),
                )
                .child(text(source).font(SMALL).color(p.text_faint)),
        );
    }
    if let Some(selected) = state.operations_starmap_selected.as_deref() {
        if let Some(id) = selected.strip_prefix("node:") {
            match map.nodes.iter().find(|node| node.id == id) {
                Some(node) => {
                    let mut lines = vec![
                        format!(
                            "Kind: {}",
                            if node.kind.is_empty() {
                                "not reported"
                            } else {
                                &node.kind
                            }
                        ),
                        format!(
                            "Category: {}",
                            if node.category.is_empty() {
                                "not reported"
                            } else {
                                &node.category
                            }
                        ),
                        format!(
                            "State: {}",
                            if node.state.is_empty() {
                                "not reported"
                            } else {
                                &node.state
                            }
                        ),
                        format!(
                            "Uses: {}",
                            node.use_count
                                .map_or("not reported".to_owned(), |uses| uses.to_string())
                        ),
                        format!("Pinned: {}", if node.pinned { "yes" } else { "no" }),
                    ];
                    if let Some(by) = &node.created_by {
                        lines.push(format!("Created by: {by}"));
                    }
                    let linked: Vec<&str> = map
                        .links
                        .iter()
                        .filter_map(|(source, target)| {
                            if source == &node.id {
                                Some(target.as_str())
                            } else if target == &node.id {
                                Some(source.as_str())
                            } else {
                                None
                            }
                        })
                        .collect();
                    lines.push(if linked.is_empty() {
                        "Linked to: nothing".to_owned()
                    } else {
                        format!("Linked to: {}", linked.join(", "))
                    });
                    panel = panel.child(
                        text(lines.join("\n"))
                            .key("starmap-detail")
                            .w_full()
                            .wrap()
                            .selectable(true)
                            .selection_color(p.selection)
                            .font(SMALL)
                            .color(p.text_muted),
                    );
                }
                None => {
                    panel = panel.child(stale_starmap_note(p));
                }
            }
        } else if let Some(index) = selected
            .strip_prefix("memory:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            match map.memory.get(index) {
                Some(card) => {
                    panel = panel.child(
                        text(card.body.clone())
                            .key("starmap-body")
                            .w_full()
                            .wrap()
                            .selectable(true)
                            .selection_color(p.selection)
                            .font(BODY)
                            .color(p.text),
                    );
                }
                None => {
                    panel = panel.child(stale_starmap_note(p));
                }
            }
        } else {
            panel = panel.child(stale_starmap_note(p));
        }
    }
    panel
}

fn stale_starmap_note(p: &Palette) -> El {
    text("This item is no longer in the starmap. Refresh or pick another one.")
        .key("starmap-stale")
        .w_full()
        .wrap()
        .font(SMALL)
        .color(p.warning)
}

/// Operations → Inbox (HER-195): a structured list of delivered runs with a read-only preview.
/// Rows show the sender (job name), status, time and unread state; the preview is plain text.
fn operations_inbox_panel(state: &State, p: &Palette) -> El {
    let inbox = state.operations_inbox();
    let mut panel = col()
        .key("inbox-panel")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(format!(
                "Inbox · {} item(s) · {} unread",
                inbox.items.len(),
                inbox.unread_count
            ))
            .key("inbox-summary")
            .font(SMALL_STRONG)
            .color(p.text),
        );
    if inbox.items.is_empty() {
        return panel.child(
            text("The Inbox is empty.")
                .key("inbox-empty")
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    for (index, item) in inbox.items.iter().enumerate() {
        let selected = state.operations_inbox_selected.as_deref() == Some(item.session_id.as_str());
        let mut status = Vec::new();
        if item.unread {
            status.push("unread");
        }
        if item.running {
            status.push("running");
        }
        let when = item
            .delivered_at
            .map(relative_time)
            .unwrap_or_else(|| "time not reported".to_owned());
        status.push(&when);
        let status = status.join(" · ");
        let session_id = item.session_id.clone();
        panel = panel.child(
            row()
                .key(format!("inbox-item-{index}"))
                .role("button")
                .label(format!("{}, {status}", item.title))
                .focusable(true)
                .press_on_return()
                .cursor(Cursor::Pointer)
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(6.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(p.hover)
                .on_press(move |s: &mut State| s.select_operations_inbox_item(&session_id))
                .child(
                    text(item.title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL_STRONG)
                        .color(if item.unread { p.text } else { p.text_muted }),
                )
                .child(text(status).font(SMALL).color(p.text_faint)),
        );
    }
    if let Some(selected) = state.operations_inbox_selected.as_deref() {
        match inbox.items.iter().find(|item| item.session_id == selected) {
            Some(item) => {
                let preview = item
                    .preview
                    .clone()
                    .unwrap_or_else(|| "No preview reported for this item.".to_owned());
                panel = panel.child(
                    text(preview)
                        .key("inbox-preview")
                        .w_full()
                        .wrap()
                        .selectable(true)
                        .selection_color(p.selection)
                        .font(BODY)
                        .color(p.text),
                );
            }
            None => {
                panel = panel.child(
                    text("This item is no longer in the Inbox. Refresh or pick another one.")
                        .key("inbox-stale")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.warning),
                );
            }
        }
    }
    panel
}

fn operations_webhooks_panel(state: &State, p: &Palette) -> El {
    let endpoints = state.operations_webhook_endpoints();
    let mut panel = col()
        .key("webhooks-panel")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(format!("Webhooks · {} endpoint(s)", endpoints.len()))
                .key("webhooks-summary")
                .font(SMALL_STRONG)
                .color(p.text),
        );
    if endpoints.is_empty() {
        return panel.child(
            text("No webhook endpoints reported by this gateway.")
                .key("webhooks-empty")
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    for (index, endpoint) in endpoints.iter().enumerate() {
        let direction = match endpoint.direction.as_str() {
            "" => "direction not reported",
            other => other,
        };
        let (status, color) = match endpoint.enabled {
            Some(true) => ("enabled", p.success),
            Some(false) => ("disabled", p.text_faint),
            None => ("status not reported", p.text_faint),
        };
        let mut detail = vec![direction.to_owned()];
        if let Some(events) = endpoint.events {
            detail.push(format!("{events} event(s)"));
        }
        if let Some(last) = &endpoint.last_delivery {
            detail.push(format!("last {last}"));
        }
        panel = panel.child(
            col()
                .key(format!("webhook-endpoint-{index}"))
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(endpoint.name.clone())
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(SMALL_STRONG)
                                .color(p.text),
                        )
                        .child(text(status).font(SMALL).color(color)),
                )
                .child(
                    text(detail.join(" · "))
                        .w_full()
                        .truncate()
                        .font(SMALL)
                        .color(p.text_faint),
                ),
        );
    }
    panel
}

/// Structured `runtime.describe` view: version, protocol and status, then the feature matrix with
/// supported / unsupported / unreported marks. Values are shown only for those fields.
fn operations_capabilities_panel(state: &State, p: &Palette) -> El {
    let caps = state.operations_capabilities();
    let summary = [
        ("Version", caps.version.as_deref()),
        ("Protocol", caps.protocol.as_deref()),
        ("Status", caps.status.as_deref()),
        ("Gateway", caps.gateway.as_deref()),
    ];
    let mut panel = col()
        .key("capabilities-panel")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft);
    for (index, (label, value)) in summary.iter().enumerate() {
        panel = panel.child(
            text(format!("{label}: {}", value.unwrap_or("not reported")))
                .key(format!("capabilities-field-{index}"))
                .font(SMALL)
                .color(if value.is_some() {
                    p.text
                } else {
                    p.text_faint
                }),
        );
    }
    if caps.features.is_empty() {
        panel = panel.child(
            text("No feature matrix reported by this gateway.")
                .key("capabilities-features-empty")
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    for (index, feature) in caps.features.iter().enumerate() {
        let (mark, color) = match feature.supported {
            Some(true) => ("supported", p.success),
            Some(false) => ("unsupported", p.text_faint),
            None => ("not reported", p.text_faint),
        };
        panel = panel.child(
            row()
                .key(format!("capabilities-feature-{index}"))
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(feature.name.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL)
                        .color(p.text),
                )
                .child(text(mark).font(SMALL).color(color)),
        );
    }
    // What this app calls, compared with the gateway's matrix. A gap is shown, never blocking.
    let mut required = col()
        .key("capabilities-required")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text("Required by this app")
                .font(SMALL_STRONG)
                .color(p.text_muted),
        );
    for (index, (feature, status)) in required_feature_statuses(&caps.features)
        .into_iter()
        .enumerate()
    {
        let (mark, color) = match status {
            RequiredFeatureStatus::Supported => ("supported", p.success),
            RequiredFeatureStatus::Unsupported => ("unsupported", p.danger),
            RequiredFeatureStatus::NotReported => ("not reported", p.text_faint),
            RequiredFeatureStatus::Missing => ("missing from gateway", p.warning),
        };
        required = required.child(
            row()
                .key(format!("capabilities-required-{index}"))
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(format!("{} · {}", feature.method, feature.module.id()))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(SMALL)
                        .color(p.text),
                )
                .child(text(mark).font(SMALL).color(color)),
        );
    }
    panel.child(required)
}

fn operations_messaging_panel(state: &State, p: &Palette) -> El {
    let platforms = state.operations_messaging_platforms();
    let mut panel = col()
        .key("messaging-panel")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            text(format!("Messaging · {} platform(s)", platforms.len()))
                .key("messaging-summary")
                .font(SMALL_STRONG)
                .color(p.text),
        );
    if platforms.is_empty() {
        return panel.child(
            text("No messaging platforms configured.".to_owned())
                .key("messaging-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    for (index, platform) in platforms.iter().enumerate() {
        let (state_text, tone) = match platform.connected {
            Some(true) => ("Connected", p.success),
            Some(false) => ("Disconnected", p.danger),
            None => ("Unknown", p.text_muted),
        };
        let mut card = col()
            .key(format!("messaging-platform-{index}"))
            .w_full()
            .min_w(0.0)
            .gap(3.0)
            .px(9.0)
            .py(7.0)
            .radius(8.0)
            .fill(p.panel)
            .border(1.0, p.border_soft)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(platform.name.clone())
                            .key(format!("messaging-platform-{index}-name"))
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text(state_text.to_owned())
                            .key(format!("messaging-platform-{index}-status"))
                            .font(SMALL_STRONG)
                            .color(tone),
                    ),
            )
            .child(
                text(format!(
                    "{} · Mode: {}",
                    clip(&platform.platform, 48),
                    clip(&platform.mode, 48)
                ))
                .key(format!("messaging-platform-{index}-mode"))
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
            );
        if let Some(last) = platform.last_activity.as_ref() {
            card = card.child(
                text(format!("Last activity: {}", clip(last, 96)))
                    .key(format!("messaging-platform-{index}-activity"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
            );
        }
        let mut counts = Vec::new();
        if let Some(conversations) = platform.conversations {
            counts.push(format!("{conversations} conversation(s)"));
        }
        if let Some(channels) = platform.channels {
            counts.push(format!("{channels} channel(s)"));
        }
        if !counts.is_empty() {
            card = card.child(
                text(counts.join(" · "))
                    .key(format!("messaging-platform-{index}-counts"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
            );
        }
        panel = panel.child(card);
    }
    panel
}

fn operations_logs_panel(state: &State, p: &Palette) -> El {
    let all = state.operations_logs_entries();
    let filtered = state.visible_operations_logs();
    let display_limit = if state.operations_logs_show_all {
        filtered.len()
    } else {
        filtered
            .len()
            .min(crate::state::OPERATIONS_LOGS_DISPLAY_LIMIT)
    };
    let count_text = if filtered.len() != all.len() {
        if display_limit < filtered.len() {
            format!(
                "Showing {} of {} matching entries ({} total)",
                display_limit,
                filtered.len(),
                all.len()
            )
        } else {
            format!("Showing {} of {} entries", filtered.len(), all.len())
        }
    } else if display_limit < all.len() {
        format!("Showing {} of {} entries", display_limit, all.len())
    } else {
        format!("{} entries", all.len())
    };
    let mut panel = col()
        .key("operations-logs-panel")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .px(12.0)
        .py(10.0)
        .radius(10.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(text("Logs".to_owned()).font(SMALL_STRONG).color(p.text))
                .child(
                    text(count_text)
                        .key("operations-logs-count")
                        .font(SMALL)
                        .color(p.text_muted),
                )
                .child(
                    text(if state.operations_logs_tail {
                        "Live tail: on"
                    } else {
                        "Live tail: off"
                    })
                    .key("operations-logs-tail-state")
                    .grow(1.0)
                    .min_w(0.0)
                    .font(SMALL)
                    .color(p.text_faint),
                )
                .child(agent_action_button(
                    "operations-logs-tail",
                    if state.operations_logs_tail {
                        "Stop tail"
                    } else {
                        "Live tail"
                    },
                    state.operations_logs_tail_possible(),
                    p,
                    |s| {
                        let on = !s.operations_logs_tail;
                        s.set_operations_logs_tail(on);
                    },
                )),
        );
    let mut filters = row()
        .key("operations-logs-filters")
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(5.0)
        .child(text("Level".to_owned()).font(SMALL).color(p.text_muted));
    for (id, label) in [
        ("all", "All"),
        ("debug", "Debug"),
        ("info", "Info"),
        ("warn", "Warn"),
        ("error", "Error"),
    ] {
        filters = filters.child(settings_choice_button(
            &format!("operations-logs-level-{id}"),
            label,
            state.operations_logs_level == id,
            p,
            move |s| s.set_operations_logs_level(id),
        ));
    }
    let has_filters =
        state.operations_logs_level != "all" || !state.operations_logs_query.text.trim().is_empty();
    filters = filters.child(agent_action_button(
        "operations-logs-clear-filters",
        "Clear filters",
        has_filters,
        p,
        |s| s.clear_operations_logs_filters(),
    ));
    panel = panel.child(filters).child(
        text_input(
            &state.operations_logs_query,
            TextStyle::new(12.0, 400.0).lh(17.0),
        )
        .key("operations-logs-filter")
        .label("Filter logs")
        .placeholder("Filter by message, source, metadata or time", p.text_faint)
        .single_line()
        .color(p.text)
        .selection_color(p.selection)
        .w_full()
        .h(32.0)
        .px(8.0)
        .radius(8.0)
        .fill(p.panel)
        .border(1.0, p.border_soft)
        .focus_border(p.accent)
        .on_edit(|s: &mut State| s.operations_logs_query_mut()),
    );
    if all.is_empty() {
        return panel.child(
            text("No log entries reported by this gateway.".to_owned())
                .key("operations-logs-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_faint),
        );
    }
    if filtered.is_empty() {
        return panel.child(
            text("No log entries match the current filters.".to_owned())
                .key("operations-logs-no-match")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        );
    }
    let show_all = state.operations_logs_show_all;
    if filtered.len() > crate::state::OPERATIONS_LOGS_DISPLAY_LIMIT {
        panel = panel.child(if show_all {
            agent_action_button(
                "operations-logs-show-less",
                "Show fewer entries",
                true,
                p,
                |s| s.set_operations_logs_show_all(false),
            )
        } else {
            agent_action_button(
                "operations-logs-show-all",
                &format!("Show all {} entries", filtered.len()),
                true,
                p,
                |s| s.set_operations_logs_show_all(true),
            )
        });
    }
    for entry in filtered.iter().take(display_limit) {
        let index = entry.index;
        let expanded = state.operations_logs_expanded.contains(&index);
        let level_color = log_level_color(&entry.level, p);
        let long_message = crate::state::operations_log_message_is_long(&entry.message);
        let message = crate::state::operations_log_message_display(&entry.message, expanded);
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(7.0)
            .child(
                text(entry.level_label.clone())
                    .key(format!("operations-logs-entry-{index}-level"))
                    .px(5.0)
                    .py(1.0)
                    .radius(4.0)
                    .fill(p.panel)
                    .font(CODE_LABEL)
                    .color(level_color),
            )
            .child(
                text(entry.timestamp.clone().unwrap_or_else(|| "—".to_owned()))
                    .key(format!("operations-logs-entry-{index}-time"))
                    .font(CODE_LABEL)
                    .color(p.text_muted),
            )
            .child(
                text(entry.source.clone().unwrap_or_else(|| "—".to_owned()))
                    .key(format!("operations-logs-entry-{index}-source"))
                    .font(SMALL)
                    .color(p.text_muted),
            );
        if long_message {
            header = header.child(agent_action_button(
                &format!("operations-logs-expand-{index}"),
                if expanded { "Show less" } else { "Show more" },
                true,
                p,
                move |s| s.toggle_operations_logs_expanded(index),
            ));
        }
        let mut card = col()
            .key(format!("operations-logs-entry-{index}"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .px(9.0)
            .py(7.0)
            .radius(8.0)
            .fill(p.panel)
            .border(1.0, p.border_soft)
            .child(header)
            .child(
                text(message)
                    .key(format!("operations-logs-entry-{index}-message"))
                    .w_full()
                    .wrap()
                    .font(CODE)
                    .color(p.text)
                    .selectable(true)
                    .selection_color(p.selection),
            );
        if let Some(metadata) = entry.metadata.as_deref() {
            card = card.child(
                text(format!(
                    "metadata: {}",
                    crate::state::operations_log_metadata_display(metadata, expanded)
                ))
                .key(format!("operations-logs-entry-{index}-metadata"))
                .w_full()
                .wrap()
                .font(CODE_LABEL)
                .color(p.text_muted)
                .selectable(true)
                .selection_color(p.selection),
            );
        }
        panel = panel.child(card);
    }
    panel
}

fn settings_choice_button(
    key: &str,
    label: &str,
    selected: bool,
    p: &Palette,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(true)
        .press_on_return()
        .h(30.0)
        .px(11.0)
        .center()
        .radius(8.0)
        .fill(if selected { p.accent_soft } else { p.panel_alt })
        .border(1.0, if selected { p.accent } else { p.border_soft })
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .on_press(move |s: &mut State| on_press(s))
        .child(
            text(label)
                .font(SMALL_STRONG)
                .color(if selected { p.accent } else { p.text_muted }),
        )
}

/// Icon of a settings navigation entry; exposed for headless tests.
#[cfg(test)]
pub(crate) fn settings_nav_icon_for_test(
    section: crate::state::SettingsSection,
) -> &'static rune::Icon {
    settings_nav_meta(section).3
}

fn settings_nav_meta(
    section: crate::state::SettingsSection,
) -> (
    &'static str,
    &'static str,
    &'static str,
    &'static rune::Icon,
) {
    use crate::state::SettingsSection;
    match section {
        SettingsSection::Preferences => (
            "settings-nav-preferences",
            "Preferences",
            "preferences general appearance theme light dark system agent actions preview separate inline tool autopredict ghost suggestion composer history",
            &glyphs::STAR,
        ),
        SettingsSection::Connection => (
            "settings-nav-connection",
            "Connection",
            "connection host profile bot sessions refresh gateway",
            &glyphs::CIRCLE_CHECK,
        ),
        SettingsSection::Models => (
            "settings-nav-models",
            "Models",
            "models model preference reasoning effort fast reset clear",
            &glyphs::SPARKLE,
        ),
        SettingsSection::Updates => (
            "settings-nav-updates",
            "Updates",
            "updates update version check automatic restart release github changelog what's new release notes changes",
            &glyphs::FILE_TEXT,
        ),
        SettingsSection::Privacy => (
            "settings-nav-privacy",
            "Privacy & data",
            "privacy data cache media reset preferences file secrets tokens",
            &glyphs::LOCK,
        ),
        SettingsSection::KeybindingsNotifications => (
            "settings-nav-keybindings",
            "Keybindings & notifications",
            "keybindings keyboard shortcuts sound notifications alerts",
            &glyphs::KEYBOARD,
        ),
        SettingsSection::LanguageBackup => (
            "settings-nav-language",
            "Language & backup",
            "language locale polish english backup vault export encrypted",
            &glyphs::COPY,
        ),
        SettingsSection::PluginsBilling => (
            "settings-nav-plugins-billing",
            "Plugins & billing",
            "plugins billing usage alerts subscriptions system",
            &glyphs::FILE_CODE,
        ),
        SettingsSection::Operations => (
            "settings-nav-operations",
            "Operations",
            "operations cron schedule usage billing logs maintenance capabilities messaging webhooks inbox starmap modules",
            &glyphs::CLOCK,
        ),
        SettingsSection::Billing => (
            "settings-nav-billing",
            "Billing & usage",
            "billing usage tokens cost subscription credits plan invoice",
            &glyphs::FILE,
        ),
        SettingsSection::System => (
            "settings-nav-system",
            "System",
            "system gateway runtime capabilities version logs status diagnostics",
            &glyphs::INFO,
        ),
    }
}

fn flatten_operational_value(
    prefix: &str,
    value: &serde_json::Value,
    out: &mut Vec<(String, String)>,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                let next = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_operational_value(&next, item, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                flatten_operational_value(&format!("{prefix}[{index}]"), item, out);
            }
        }
        serde_json::Value::Null => {}
        serde_json::Value::Bool(value) => out.push((prefix.to_owned(), value.to_string())),
        serde_json::Value::Number(value) => out.push((prefix.to_owned(), value.to_string())),
        serde_json::Value::String(value) => out.push((prefix.to_owned(), value.clone())),
    }
}

fn operational_page_rows(
    prefix: &str,
    loading: bool,
    error: &Option<String>,
    data: &Option<serde_json::Value>,
    p: &Palette,
) -> El {
    if loading {
        return text("Loading…")
            .key(format!("{prefix}-loading"))
            .w_full()
            .wrap()
            .font(BODY)
            .color(p.text_muted);
    }
    if let Some(error) = error {
        return text(error.clone())
            .key(format!("{prefix}-error"))
            .role("alert")
            .w_full()
            .wrap()
            .font(SMALL)
            .color(p.danger);
    }
    if let Some(data) = data {
        let mut lines = Vec::new();
        flatten_operational_value("", data, &mut lines);
        if lines.is_empty() {
            return text("No data reported by the gateway.")
                .key(format!("{prefix}-empty"))
                .w_full()
                .wrap()
                .font(BODY)
                .color(p.text_faint);
        }
        let mut rows = col().key(format!("{prefix}-content")).w_full().gap(5.0);
        for (key, value) in lines.into_iter().take(120) {
            rows = rows.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(12.0)
                    .child(
                        text(key)
                            .w(310.0)
                            .min_w(0.0)
                            .truncate()
                            .font(TextStyle::new(12.0, 500.0).lh(18.0).mono())
                            .color(p.text_muted),
                    )
                    .child(
                        text(clip(&value, 300))
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL)
                            .color(p.text)
                            .selectable(true),
                    ),
            );
        }
        return rows;
    }
    text("Press Refresh to load this page.")
        .key(format!("{prefix}-empty"))
        .w_full()
        .wrap()
        .font(BODY)
        .color(p.text_faint)
}

fn settings_notifications_card(state: &State, p: &Palette) -> El {
    use crate::notifications::NotificationKind;
    let mut rows = vec![settings_row(
        "Native notification service",
        "Availability of the desktop notification service. Unsupported systems degrade safely.",
        col().max_w(360.0).items_end().child(
            text(state.notification_status_label().to_owned())
                .key("settings-notification-status")
                .role("status")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted),
        ),
        p,
    )];
    rows.push(settings_row(
        "Native notifications",
        "Master switch for OS notifications. Preferences are safe booleans and never store prompt content or secrets.",
        row()
            .items_center()
            .gap(6.0)
            .child(settings_choice_button(
                "settings-native-notifications-on",
                "On",
                state.notification_prefs().enabled,
                p,
                |s| s.set_native_notifications_enabled(true),
            ))
            .child(settings_choice_button(
                "settings-native-notifications-off",
                "Off",
                !state.notification_prefs().enabled,
                p,
                |s| s.set_native_notifications_enabled(false),
            )),
        p,
    ));
    let mut test_control = col().w_full().min_w(0.0).gap(6.0).child(
        row()
            .items_center()
            .flex_wrap()
            .gap(8.0)
            .child(agent_action_button(
                "settings-notification-test",
                "Send test notification",
                true,
                p,
                |s| s.send_test_notification(),
            ))
            .child(agent_action_button(
                "settings-notification-refresh",
                "Check availability",
                true,
                p,
                |s| {
                    s.dismiss_notification_test_result();
                    s.refresh_notification_availability();
                },
            )),
    );
    if let Some(result) = &state.notification_state.test_result {
        test_control = test_control.child(
            text(result.message())
                .key("settings-notification-test-result")
                .role(if result.was_sent() { "status" } else { "alert" })
                .w_full()
                .wrap()
                .font(SMALL)
                .color(if result.was_sent() {
                    p.success
                } else {
                    p.danger
                }),
        );
    }
    rows.push(settings_row(
        "Send test notification",
        "Posts one test notification through the system service and reports success, error or unsupported.",
        test_control,
        p,
    ));
    for kind in NotificationKind::ALL {
        let enabled = state.notification_prefs().kind_enabled(kind);
        rows.push(settings_row(
            kind.title(),
            kind.description(),
            row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    &format!("settings-notify-kind-{}-on", kind.id()),
                    "On",
                    enabled,
                    p,
                    move |s| s.set_notification_kind_enabled(kind, true),
                ))
                .child(settings_choice_button(
                    &format!("settings-notify-kind-{}-off", kind.id()),
                    "Off",
                    !enabled,
                    p,
                    move |s| s.set_notification_kind_enabled(kind, false),
                )),
            p,
        ));
    }
    settings_card("settings-card-notifications", "Notifications", rows, p)
}

fn settings_row(title: &str, description: &str, control: El, p: &Palette) -> El {
    row()
        .w_full()
        .items_center()
        .gap(28.0)
        .px(18.0)
        .py(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text(title).font(BODY_STRONG).color(p.text))
                .child(
                    text(description)
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.text_muted),
                ),
        )
        .child(control)
}

/// Padding for a card body that is not a `settings_row` (rows built from raw elements), so its
/// text keeps the same inset as settings rows instead of touching the card border.
fn settings_card_body(child: El) -> El {
    col().w_full().min_w(0.0).px(18.0).py(16.0).child(child)
}

fn settings_divider(p: &Palette) -> El {
    row()
        .w_full()
        .px(18.0)
        .child(el().grow(1.0).h(1.0).fill(p.border_soft))
}

fn settings_value(value: String, p: &Palette) -> El {
    col()
        .max_w(360.0)
        .items_end()
        .child(text(value).w_full().wrap().font(SMALL).color(p.text_muted))
}

fn settings_card(key: &str, heading: &str, rows: Vec<El>, p: &Palette) -> El {
    let mut list = col()
        .key(key)
        .w_full()
        .radius(13.0)
        .fill(p.panel)
        .border(1.0, p.border);
    for (index, row_el) in rows.into_iter().enumerate() {
        if index > 0 {
            list = list.child(settings_divider(p).key(format!("{key}-divider-{index}")));
        }
        list = list.child(
            col()
                .key(format!("{key}-row-{index}"))
                .w_full()
                .child(row_el),
        );
    }
    col()
        .w_full()
        .gap(10.0)
        .child(
            text(heading)
                .font(TextStyle::new(13.0, 600.0).lh(18.0))
                .color(p.text_muted),
        )
        .child(list)
}

fn settings_changelog_card(state: &State, p: &Palette) -> El {
    let current = crate::updater::VERSION;
    let mut versions: Vec<String> = Vec::new();
    if let Some(update) = state.updater.update_version() {
        versions.push(update.to_owned());
    }
    if !versions.iter().any(|version| version == current) {
        versions.push(current.to_owned());
    }
    let mut blocks = col().key("settings-changelog").w_full().gap(16.0);
    for version in versions {
        let is_update = version != current;
        let mut heading_row = row().w_full().items_center().gap(8.0).child(
            text(if is_update {
                format!("What's new in {version}")
            } else {
                format!("{version} — What's new")
            })
            .font(TextStyle::new(13.0, 600.0).lh(18.0))
            .color(p.text_muted),
        );
        if is_update {
            heading_row = heading_row.child(
                text("Update available")
                    .font(TextStyle::new(10.0, 700.0).lh(14.0))
                    .color(p.accent)
                    .px(7.0)
                    .py(2.0)
                    .radius(600.0)
                    .fill(p.accent_soft),
            );
        }
        if let Some(date) =
            crate::changelog::release_notes(&version).and_then(|release| release.date)
        {
            heading_row = heading_row.child(text(date).font(SMALL).color(p.text_faint));
        }
        let mut block = col()
            .key(format!("settings-changelog-{version}"))
            .w_full()
            .gap(8.0)
            .child(heading_row);
        if let Some(notes) = state.updater.release_notes_text(&version) {
            block = block.child(
                col()
                    .key(format!("settings-changelog-body-{version}"))
                    .w_full()
                    .px(18.0)
                    .py(14.0)
                    .radius(13.0)
                    .fill(p.panel)
                    .border(1.0, p.border)
                    .child(render_markdown(
                        &format!("settings-changelog-md-{version}"),
                        &notes,
                        state,
                        p,
                    )),
            );
        } else if state.updater.release_notes_loading(&version) {
            block = block.child(
                text(format!("Loading release notes for {version}…"))
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted)
                    .px(18.0)
                    .py(12.0)
                    .radius(13.0)
                    .fill(p.panel)
                    .border(1.0, p.border),
            );
        } else {
            let message = if state.updater.release_notes_failed(&version) {
                format!(
                    "Release notes for {version} could not be loaded. They are also published on the GitHub release page."
                )
            } else {
                format!("No release notes are available for {version} in this build.")
            };
            block = block.child(
                text(message)
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_muted)
                    .px(18.0)
                    .py(12.0)
                    .radius(13.0)
                    .fill(p.panel)
                    .border(1.0, p.border),
            );
        }
        blocks = blocks.child(block);
    }
    col()
        .w_full()
        .gap(10.0)
        .child(
            text("Changelog")
                .font(TextStyle::new(13.0, 600.0).lh(18.0))
                .color(p.text_muted),
        )
        .child(blocks)
}

fn settings_model_control(state: &State, p: &Palette) -> El {
    let current = state
        .preferred_model
        .as_ref()
        .map(|model| model.label())
        .unwrap_or_else(|| "Follow the profile default".to_owned());
    let open = state.settings_model_open;
    let enabled = !state.busy && (state.phase == Phase::Ready || state.demo);
    let mut button = row()
        .key("settings-model-toggle")
        .role("button")
        .label(format!("Preferred model: {current}. Change model"))
        .expanded(open)
        .focusable(enabled)
        .press_on_return()
        .items_center()
        .gap(7.0)
        .h(30.0)
        .px(11.0)
        .radius(8.0)
        .fill(if open { p.accent_soft } else { p.panel_alt })
        .border(1.0, if open { p.accent } else { p.border_soft })
        .child(text(clip(&current, 34)).font(SMALL_STRONG).color(if open {
            p.accent
        } else {
            p.text
        }))
        .child(
            text(if open { "▴" } else { "▾" })
                .font(SMALL)
                .color(p.text_faint),
        );
    if enabled {
        button = button
            .hover_fill(p.hover)
            .press_fill(p.selected)
            .on_press(|s: &mut State| s.toggle_settings_model_picker());
    } else {
        button = button.disabled(true);
    }
    button
}

fn settings_model_panel(state: &State, p: &Palette) -> El {
    let query = state.settings_model_search.text.trim().to_lowercase();
    let mut list = col().key("settings-model-list").w_full().gap(2.0);
    let mut matched = 0usize;
    for (provider_index, provider) in state.model_providers.iter().enumerate() {
        let provider_label = if provider.name.trim().is_empty() {
            provider.slug.clone()
        } else {
            provider.name.clone()
        };
        let provider_matches = query.is_empty()
            || provider_label.to_lowercase().contains(&query)
            || provider.slug.to_lowercase().contains(&query);
        let models: Vec<(usize, &String)> = provider
            .models
            .iter()
            .enumerate()
            .filter(|(_, model)| provider_matches || model.to_lowercase().contains(&query))
            .collect();
        if models.is_empty() {
            continue;
        }
        matched += models.len();
        let mut group = col()
            .key(format!("settings-model-group-{provider_index}"))
            .w_full()
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .pt(7.0)
                    .pb(2.0)
                    .child(
                        text(provider_label.clone())
                            .font(SMALL_STRONG)
                            .color(p.text_muted),
                    )
                    .child(
                        text(format!("{} models", provider.models.len()))
                            .font(SMALL)
                            .color(p.text_faint),
                    ),
            );
        if provider.authenticated == Some(false)
            || provider
                .warning
                .as_deref()
                .is_some_and(|warning| !warning.trim().is_empty())
        {
            group = group.child(
                text(
                    provider
                        .warning
                        .clone()
                        .filter(|warning| !warning.trim().is_empty())
                        .unwrap_or_else(|| "Provider is not signed in.".to_owned()),
                )
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning)
                .px(8.0)
                .pb(2.0),
            );
        }
        for (model_index, model) in models {
            let selected = state.preferred_model.as_ref().is_some_and(|choice| {
                choice.model == *model
                    && (choice.provider == provider.slug || choice.provider.is_empty())
            });
            let requested_provider = provider.slug.clone();
            let requested_model = model.clone();
            group = group.child(
                row()
                    .key(format!(
                        "settings-model-option-{provider_index}-{model_index}"
                    ))
                    .role("button")
                    .label(format!("Use {model} from {provider_label}"))
                    .checked(selected)
                    .focusable(true)
                    .press_on_return()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .h(30.0)
                    .px(8.0)
                    .radius(6.0)
                    .fill(if selected {
                        p.accent_soft
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(p.hover)
                    .press_fill(p.selected)
                    .on_press(move |s: &mut State| {
                        s.set_preferred_model_from_settings(&requested_provider, &requested_model)
                    })
                    .child(
                        text(if selected { "✓" } else { "" })
                            .w(14.0)
                            .font(SMALL_STRONG)
                            .color(p.accent),
                    )
                    .child(
                        text(model.clone())
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(if selected { SMALL_STRONG } else { BODY })
                            .color(p.text),
                    ),
            );
        }
        list = list.child(group);
    }
    if matched == 0 {
        let message = if state.model_providers.is_empty() && state.model_catalog_loading {
            "Loading models…"
        } else if state.model_providers.is_empty() {
            "No models are available for this profile. Configure a provider in Hermes first."
        } else {
            "No models match your search."
        };
        list = list.child(
            text(message)
                .w_full()
                .wrap()
                .font(BODY)
                .color(p.text_muted)
                .padding(10.0),
        );
    }
    let search = text_input(
        &state.settings_model_search,
        TextStyle::new(13.0, 400.0).lh(18.0),
    )
    .key("settings-model-search")
    .label("Search models")
    .placeholder("Search providers or models", p.text_faint)
    .single_line()
    .color(p.text)
    .selection_color(p.selection)
    .w_full()
    .h(32.0)
    .px(9.0)
    .py(6.0)
    .radius(8.0)
    .fill(p.panel)
    .border(1.0, p.border_soft)
    .focus_border(p.accent)
    .on_edit(|s: &mut State| &mut s.settings_model_search);
    col()
        .key("settings-model-panel")
        .w_full()
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .fill(p.panel_alt)
        .border_sides([1.0, 0.0, 1.0, 0.0], p.border_soft)
        .child(search)
        .child(
            col()
                .key("settings-model-list-scroll")
                .w_full()
                .h(220.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list)
                .scroll_bar_styled(avatar_scroll_bar(p)),
        )
}

fn settings_effort_control(state: &State, p: &Palette) -> El {
    let current = normalize_effort(&state.reasoning_effort);
    let mut choices = row().items_center().gap(4.0).flex_wrap().max_w(460.0);
    for (value, label) in [
        ("", "Default"),
        ("none", "Off"),
        ("minimal", "Min"),
        ("low", "Low"),
        ("medium", "Med"),
        ("high", "High"),
        ("xhigh", "XHigh"),
        ("max", "Max"),
        ("ultra", "Ultra"),
    ] {
        let key = format!(
            "settings-effort-{}",
            if value.is_empty() { "default" } else { value }
        );
        choices = choices.child(settings_choice_button(
            &key,
            label,
            current == value,
            p,
            move |s: &mut State| s.set_default_reasoning_effort(value),
        ));
    }
    choices
}

fn settings_fast_control(state: &State, p: &Palette) -> El {
    row()
        .items_center()
        .gap(4.0)
        .child(settings_choice_button(
            "settings-fast-off",
            "Off",
            !state.fast_mode,
            p,
            |s: &mut State| s.set_default_fast_mode(false),
        ))
        .child(settings_choice_button(
            "settings-fast-on",
            "On",
            state.fast_mode,
            p,
            |s: &mut State| s.set_default_fast_mode(true),
        ))
}

fn settings_popup(state: &State, p: &Palette) -> El {
    use crate::state::SettingsSection;
    let dark = state.appearance;
    let query = state.settings_search.text.trim().to_lowercase();

    let mut nav = col().key("settings-navigation").w_full().gap(3.0);
    let mut visible_sections = 0usize;
    for section in [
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
    ] {
        let (key, label, keywords, glyph) = settings_nav_meta(section);
        if !query.is_empty() && !label.to_lowercase().contains(&query) && !keywords.contains(&query)
        {
            continue;
        }
        visible_sections += 1;
        let selected = state.settings_section == section;
        nav = nav.child(full_page_nav_item(
            key,
            label,
            glyph,
            selected,
            true,
            p,
            move |s, _tx| s.set_settings_section(section),
        ));
    }
    if visible_sections == 0 {
        nav = nav.child(
            text("No matching sections")
                .key("settings-search-empty")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.text_muted)
                .px(10.0)
                .py(8.0),
        );
    }

    let search = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .h(36.0)
        .px(9.0)
        .radius(8.0)
        .fill(p.panel_alt)
        .border(1.0, p.border_soft)
        .child(
            icon(&glyphs::SEARCH, 14.0)
                .color(p.text_faint)
                .a11y_hidden(),
        )
        .child(
            text_input(&state.settings_search, TextStyle::new(13.0, 400.0).lh(18.0))
                .key("settings-search")
                .label("Search settings")
                .placeholder("Search settings", p.text_faint)
                .single_line()
                .color(p.text)
                .selection_color(p.selection)
                .grow(1.0)
                .min_w(0.0)
                .h(26.0)
                .px(0.0)
                .py(4.0)
                .fill(Color::TRANSPARENT)
                .border(0.0, Color::TRANSPARENT)
                .focus_border(p.accent)
                .on_edit(|s: &mut State| &mut s.settings_search),
        );

    let sidebar = col()
        .key("settings-sidebar")
        .w(300.0)
        .h_full()
        .min_h(0.0)
        .fill(p.sidebar)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border_soft)
        .px(18.0)
        .py(20.0)
        .gap(14.0)
        .child(full_page_back_button(
            "settings-back-to-app",
            true,
            p,
            |s| s.close_settings(),
        ))
        .child(search)
        .child(
            col()
                .key("settings-navigation-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(nav)
                .scroll_bar_styled(avatar_scroll_bar(p)),
        )
        .child(
            text("Esc returns to the application")
                .w_full()
                .font(SMALL)
                .color(p.text_faint),
        );

    let content = match state.settings_section {
        SettingsSection::Preferences => {
            let appearance = row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    "settings-theme-system",
                    "System",
                    dark.is_none(),
                    p,
                    |s: &mut State| s.set_appearance(None),
                ))
                .child(settings_choice_button(
                    "settings-theme-light",
                    "Light",
                    dark == Some(false),
                    p,
                    |s: &mut State| s.set_appearance(Some(false)),
                ))
                .child(settings_choice_button(
                    "settings-theme-dark",
                    "Dark",
                    dark == Some(true),
                    p,
                    |s: &mut State| s.set_appearance(Some(true)),
                ));
            let preview = row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    "settings-action-preview-separate",
                    "Separate",
                    state.tool_action_preview_mode == ToolActionPreview::Separate,
                    p,
                    |s: &mut State| s.set_tool_action_preview_mode(ToolActionPreview::Separate),
                ))
                .child(settings_choice_button(
                    "settings-action-preview-inline",
                    "Inline",
                    state.tool_action_preview_mode == ToolActionPreview::Inline,
                    p,
                    |s: &mut State| s.set_tool_action_preview_mode(ToolActionPreview::Inline),
                ));
            let composer_autopredict = row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    "settings-composer-autopredict-on",
                    "On",
                    state.composer_autopredict,
                    p,
                    |s: &mut State| s.set_composer_autopredict(true),
                ))
                .child(settings_choice_button(
                    "settings-composer-autopredict-off",
                    "Off",
                    !state.composer_autopredict,
                    p,
                    |s: &mut State| s.set_composer_autopredict(false),
                ));
            let chat_width = row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    "settings-chat-width-standard",
                    "Standard",
                    state.chat_width == ChatWidth::Standard,
                    p,
                    |s: &mut State| s.set_chat_width(ChatWidth::Standard),
                ))
                .child(settings_choice_button(
                    "settings-chat-width-wide",
                    "Wide",
                    state.chat_width == ChatWidth::Wide,
                    p,
                    |s: &mut State| s.set_chat_width(ChatWidth::Wide),
                ))
                .child(settings_choice_button(
                    "settings-chat-width-full",
                    "Full",
                    state.chat_width == ChatWidth::Full,
                    p,
                    |s: &mut State| s.set_chat_width(ChatWidth::Full),
                ));
            let session_density = row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    "settings-session-density-standard",
                    "Standard",
                    !state.compact_session_list,
                    p,
                    |s: &mut State| s.set_compact_session_list(false),
                ))
                .child(settings_choice_button(
                    "settings-session-density-compact",
                    "Compact",
                    state.compact_session_list,
                    p,
                    |s: &mut State| s.set_compact_session_list(true),
                ));
            settings_card(
                "settings-card-preferences",
                "General",
                vec![
                    settings_row(
                        "Appearance",
                        "Choose a theme for the whole application. System follows your desktop setting.",
                        appearance,
                        p,
                    ),
                    settings_row(
                        "Chat panel width",
                        "Standard centers the transcript at 880 pt, Wide at 1200 pt, Full uses all available space beside the sidebars.",
                        chat_width,
                        p,
                    ),
                    settings_row(
                        "Session list density",
                        "Standard shows session metadata on two lines. Compact fits each session on one line with the last activity time beside the title.",
                        session_density,
                        p,
                    ),
                    settings_row(
                        "New action preview",
                        "Collapsed tool groups briefly show the newest live action as a separate row or inline after the header.",
                        preview,
                        p,
                    ),
                    settings_row(
                        "Composer autopredict",
                        "Show inline ghost-text completions from past prompts and next-message suggestions while typing.",
                        composer_autopredict,
                        p,
                    ),
                ],
                p,
            )
        }
        SettingsSection::Connection => {
            let local_api = if state.demo {
                "Demo fixtures".to_owned()
            } else if state.api_origin().is_some() {
                "REST session list available".to_owned()
            } else {
                "Preview list fallback".to_owned()
            };
            let refresh_enabled = !state.demo && state.phase == Phase::Ready && !state.busy;
            let refresh_control = row()
                .items_center()
                .gap(8.0)
                .child(agent_action_button(
                    "settings-refresh-profiles",
                    "Refresh profiles",
                    refresh_enabled,
                    p,
                    |s| s.refresh_profiles_from_settings(),
                ))
                .child(
                    text(if refresh_enabled {
                        ""
                    } else if state.demo {
                        "demo"
                    } else {
                        "idle only"
                    })
                    .font(SMALL)
                    .color(p.text_faint),
                );
            let headers_draft = &state.connection_headers_draft;
            let headers_input =
                text_input(headers_draft, TextStyle::new(12.0, 400.0).lh(17.0).mono())
                    .key("settings-headers")
                    .label("Request headers")
                    .placeholder(
                        "CF-Access-Client-Id: …\nX-Proxy-Header: value",
                        p.text_faint,
                    )
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .min_h(74.0)
                    .max_h(140.0)
                    .px(10.0)
                    .py(8.0)
                    .radius(8.0)
                    .fill(p.panel_alt)
                    .border(1.0, p.border_soft)
                    .on_edit(|s: &mut State| s.connection_headers_draft_mut());
            let headers_message = state.connection_headers_error.clone().unwrap_or_else(|| {
                "One Name: value per line. Headers stay in memory for this run only.".to_owned()
            });
            let headers_control = col()
                .w_full()
                .max_w(360.0)
                .gap(6.0)
                .child(headers_input)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(agent_action_button(
                            "settings-apply-headers",
                            "Apply & reconnect",
                            !state.demo,
                            p,
                            |s| s.apply_connection_headers(),
                        ))
                        .child(
                            text(headers_message)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap()
                                .font(SMALL)
                                .color(if state.connection_headers_error.is_some() {
                                    p.danger
                                } else {
                                    p.text_faint
                                }),
                        ),
                );
            let connection_card = settings_card(
                "settings-card-connection",
                "Connection",
                vec![
                    settings_row(
                        "Host",
                        "Gateway currently attached to this window.",
                        settings_value(state.host.clone(), p),
                        p,
                    ),
                    settings_row(
                        "Profile / bot",
                        "Canonical profile whose sessions, model catalog and agents are active.",
                        settings_value(
                            format!(
                                "{} ({}) · {}",
                                state.profile_label(),
                                state.profile,
                                state.phase.label()
                            ),
                            p,
                        ),
                        p,
                    ),
                    settings_row(
                        "Session list",
                        "Source used to populate the sidebar session rows.",
                        settings_value(local_api, p),
                        p,
                    ),
                    settings_row(
                        "Profile roster",
                        "Reload the profile and bot roster from the gateway.",
                        refresh_control,
                        p,
                    ),
                    settings_row(
                        "Request headers",
                        "Additional HTTP and WebSocket headers for a remote gateway (Cloudflare Access, deployment proxy). Values are kept only in memory and never written to preferences.",
                        headers_control,
                        p,
                    ),
                ],
                p,
            );

            let mut connection_rows = vec![settings_card_body(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .flex_wrap()
                    .child(agent_action_button(
                        "connection-add",
                        "Add connection",
                        true,
                        p,
                        |s| s.open_add_connection(),
                    ))
                    .child(agent_action_button(
                        "connection-import",
                        "Import gateway-connections.json",
                        true,
                        p,
                        |s| s.import_gateway_connections(),
                    ))
                    .child(
                        text("Labels, URLs and auth modes are saved; tokens and header values stay in memory only.")
                            .grow(1.0)
                            .min_w(160.0)
                            .wrap()
                            .font(SMALL)
                            .color(p.text_faint),
                    )),
            ];
            if state.saved_connections.is_empty() {
                connection_rows.push(settings_card_body(
                    text(
                        "No saved connections yet. Add one or import the Hermes Desktop registry.",
                    )
                    .key("connection-empty")
                    .w_full()
                    .wrap()
                    .font(SMALL)
                    .color(p.text_faint),
                ));
            }
            for saved in &state.saved_connections {
                let active = state.active_connection_id.as_deref() == Some(saved.id.as_str());
                let id = saved.id.clone();
                let detail = if saved.kind == "local" {
                    "Local gateway attach".to_owned()
                } else {
                    format!(
                        "Remote · {} · auth {}",
                        saved.url.as_deref().unwrap_or("(no URL)"),
                        if saved.auth_mode.is_empty() {
                            "password"
                        } else {
                            saved.auth_mode.as_str()
                        }
                    )
                };
                let controls = row()
                    .items_center()
                    .gap(6.0)
                    .child(agent_action_button(
                        &format!("connection-switch-{}", saved.id),
                        if active { "Active" } else { "Use" },
                        !active,
                        p,
                        move |s| s.switch_saved_connection(&id),
                    ))
                    .child(agent_action_button(
                        &format!("connection-edit-{}", saved.id),
                        "Edit",
                        true,
                        p,
                        {
                            let id = saved.id.clone();
                            move |s| s.open_edit_connection(&id)
                        },
                    ))
                    .child(agent_action_button(
                        &format!("connection-delete-{}", saved.id),
                        "Delete",
                        true,
                        p,
                        {
                            let id = saved.id.clone();
                            move |s| s.delete_saved_connection(&id)
                        },
                    ));
                connection_rows.push(settings_row(&saved.label, &detail, controls, p));
            }
            if let Some(error) = &state.connection_error {
                connection_rows.push(
                    text(error.clone())
                        .key("connection-error")
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                );
            }
            if let Some(status) = &state.connection_status {
                connection_rows.push(settings_card_body(
                    text(status.clone())
                        .key("connection-status")
                        .role("status")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.success),
                ));
            }
            let connections_card = settings_card(
                "settings-card-connections",
                "Saved connections",
                connection_rows,
                p,
            );

            let mut stack = col()
                .w_full()
                .gap(18.0)
                .child(connection_card)
                .child(connections_card);
            if state.connection_dialog_open {
                let kind_control = row()
                    .items_center()
                    .gap(6.0)
                    .child(settings_choice_button(
                        "connection-kind-local",
                        "Local",
                        state.connection_form_kind == "local",
                        p,
                        |s| s.set_connection_form_kind("local"),
                    ))
                    .child(settings_choice_button(
                        "connection-kind-remote",
                        "Remote",
                        state.connection_form_kind == "remote",
                        p,
                        |s| s.set_connection_form_kind("remote"),
                    ));
                let auth_control = row()
                    .items_center()
                    .gap(6.0)
                    .child(settings_choice_button(
                        "connection-auth-token",
                        "Token",
                        state.connection_form_auth == "token",
                        p,
                        |s| s.set_connection_form_auth("token"),
                    ))
                    .child(settings_choice_button(
                        "connection-auth-password",
                        "Login",
                        state.connection_form_auth == "password",
                        p,
                        |s| s.set_connection_form_auth("password"),
                    ))
                    .child(settings_choice_button(
                        "connection-auth-oauth",
                        "OAuth",
                        state.connection_form_auth == "oauth",
                        p,
                        |s| s.set_connection_form_auth("oauth"),
                    ));
                let field = |key: &str,
                             label: &str,
                             placeholder: &str,
                             draft: &TextEdit,
                             on_edit: fn(&mut State) -> &mut TextEdit,
                             p: &Palette| {
                    text_input(draft, TextStyle::new(13.0, 400.0).lh(18.0))
                        .key(key)
                        .label(label)
                        .placeholder(placeholder, p.text_faint)
                        .single_line()
                        .color(p.text)
                        .selection_color(p.selection)
                        .w_full()
                        .h(34.0)
                        .px(9.0)
                        .py(6.0)
                        .radius(8.0)
                        .fill(p.panel)
                        .border(1.0, p.border_soft)
                        .focus_border(p.accent)
                        .on_edit(on_edit)
                };
                let mut dialog = col()
                    .key("connection-dialog")
                    .w_full()
                    .gap(10.0)
                    .child(
                        text("Add or edit connection")
                            .font(H2)
                            .color(p.text),
                    )
                    .child(settings_row(
                        "Label",
                        "Shown in the saved connection switcher.",
                        field(
                            "connection-form-label",
                            "Connection label",
                            "Office gateway",
                            &state.connection_form_label,
                            |s| &mut s.connection_form_label,
                            p,
                        ),
                        p,
                    ))
                    .child(settings_row(
                        "Mode",
                        "Local attaches to this machine's gateway; Remote dials a URL.",
                        kind_control,
                        p,
                    ))
                    .child(settings_row(
                        "Gateway URL",
                        "HTTP(S) or WS(S) base URL for a remote gateway.",
                        field(
                            "connection-form-url",
                            "Gateway URL",
                            "https://gateway.example/hermes",
                            &state.connection_form_url,
                            |s| &mut s.connection_form_url,
                            p,
                        ),
                        p,
                    ))
                    .child(settings_row(
                        "Authentication",
                        "Token uses an in-memory session token; Login/OAuth show the sign-in or device card.",
                        auth_control,
                        p,
                    ))
                    .child(settings_row(
                        "Session token",
                        "Optional when editing; never displayed or written to preferences.",
                        field(
                            "connection-form-token",
                            "Token",
                            "Leave blank to keep existing in-memory token",
                            &state.connection_form_token,
                            |s| &mut s.connection_form_token,
                            p,
                        ),
                        p,
                    ))
                    .child(settings_row(
                        "Default profile",
                        "Optional Hermes profile for this connection.",
                        field(
                            "connection-form-profile",
                            "Profile",
                            "default",
                            &state.connection_form_profile,
                            |s| &mut s.connection_form_profile,
                            p,
                        ),
                        p,
                    ))
                    .child(settings_row(
                        "Request headers",
                        "One Name: value per line; kept only in memory for this connection.",
                        {
                            let headers = text_input(
                                &state.connection_form_headers,
                                TextStyle::new(12.0, 400.0).lh(17.0).mono(),
                            )
                            .key("connection-form-headers")
                            .label("Connection headers")
                            .placeholder("X-Proxy-Header: value", p.text_faint)
                            .color(p.text)
                            .selection_color(p.selection)
                            .w_full()
                            .min_h(60.0)
                            .max_h(110.0)
                            .px(9.0)
                            .py(7.0)
                            .radius(8.0)
                            .fill(p.panel)
                            .border(1.0, p.border_soft)
                            .on_edit(|s: &mut State| &mut s.connection_form_headers);
                            col()
                                .w_full()
                                .max_w(360.0)
                                .gap(6.0)
                                .child(headers)
                                .child(
                                    text("Leave blank when editing to keep existing in-memory headers.")
                                        .w_full()
                                        .wrap()
                                        .font(SMALL)
                                        .color(p.text_faint),
                                )
                        },
                        p,
                    ));
                if let Some(error) = &state.connection_form_error {
                    dialog = dialog.child(
                        text(error.clone())
                            .key("connection-form-error")
                            .role("alert")
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.danger),
                    );
                }
                dialog = dialog.child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(agent_action_button(
                            "connection-form-save",
                            "Save connection",
                            true,
                            p,
                            |s| s.save_connection_form(),
                        ))
                        .child(agent_action_button(
                            "connection-form-cancel",
                            "Cancel",
                            true,
                            p,
                            |s| s.cancel_connection_dialog(),
                        )),
                );
                stack = stack.child(
                    col()
                        .w_full()
                        .padding(18.0)
                        .radius(12.0)
                        .fill(p.panel)
                        .border(1.0, p.border)
                        .child(dialog),
                );
            }
            stack
        }
        SettingsSection::Models => {
            let model_control = settings_model_control(state, p);
            let mut rows = vec![settings_row(
                "Preferred model",
                "Starts new chats with the model you pick here. Per-agent defaults are configured in Agent configuration.",
                model_control,
                p,
            )];
            if state.settings_model_open {
                rows.push(settings_model_panel(state, p));
            }
            rows.push(settings_row(
                "Reasoning effort",
                "Default reasoning effort inherited by new chats. Off disables reasoning on new chats.",
                settings_effort_control(state, p),
                p,
            ));
            rows.push(settings_row(
                "Fast mode",
                "Default Fast mode inherited by new chats when the model supports it.",
                settings_fast_control(state, p),
                p,
            ));
            rows.push(settings_row(
                "Reset model preferences",
                "Forget the preferred model, reasoning effort and Fast setting saved for new chats.",
                agent_action_button(
                    "settings-clear-model",
                    "Clear model preferences",
                    true,
                    p,
                    |s| s.clear_model_preferences(),
                ),
                p,
            ));
            settings_card("settings-card-models", "Models", rows, p)
        }
        SettingsSection::Updates => {
            let status = state.updater.status.clone();
            let auto = row()
                .items_center()
                .gap(6.0)
                .child(settings_choice_button(
                    "settings-update-auto-on",
                    "On",
                    state.updater.auto_check,
                    p,
                    |s: &mut State| s.set_auto_check_updates(true),
                ))
                .child(settings_choice_button(
                    "settings-update-auto-off",
                    "Off",
                    !state.updater.auto_check,
                    p,
                    |s: &mut State| s.set_auto_check_updates(false),
                ));
            let check_control = row()
                .items_center()
                .gap(8.0)
                .child(agent_action_button(
                    "settings-check-updates",
                    "Check now",
                    status.can_check(),
                    p,
                    |s| s.check_for_updates(),
                ))
                .child(
                    text(if status.is_busy() {
                        status.phase.label()
                    } else {
                        ""
                    })
                    .font(SMALL)
                    .color(p.text_faint),
                );
            let mut rows = vec![
                settings_row(
                    "Current version",
                    "Version and release channel of this Hermes Rune build.",
                    settings_value(
                        format!(
                            "{} ({})",
                            crate::updater::VERSION,
                            crate::updater::build_channel()
                        ),
                        p,
                    ),
                    p,
                ),
                settings_row(
                    "Automatic updates",
                    "Checks GitHub Releases shortly after launch and every six hours, downloads and verifies updates in the background, then asks before restarting.",
                    auto,
                    p,
                ),
                settings_row(
                    "Status",
                    "Current update check, download and install state.",
                    settings_value(crate::updater::status_line(&status), p),
                    p,
                ),
                settings_row(
                    "Check now",
                    "Ask GitHub Releases for the latest signed release manifest.",
                    check_control,
                    p,
                ),
            ];
            if status.can_install() {
                rows.push(settings_row(
                    "Install update",
                    "Restart into the downloaded and verified version. Your chats and preferences stay untouched.",
                    agent_action_button(
                        "settings-install-update",
                        "Restart to update",
                        true,
                        p,
                        |s| s.install_update(),
                    ),
                    p,
                ));
            }
            col()
                .w_full()
                .gap(18.0)
                .child(settings_card("settings-card-updates", "Updates", rows, p))
                .child(settings_changelog_card(state, p))
        }
        SettingsSection::KeybindingsNotifications => {
            let mut rows = vec![
                settings_row(
                    "Notification sound",
                    "Play a subtle sound for approvals and completion alerts (safe preference only).",
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(settings_choice_button(
                            "settings-notify-sound-on",
                            "On",
                            state.notification_sound,
                            p,
                            |s| s.set_notification_sound(true),
                        ))
                        .child(settings_choice_button(
                            "settings-notify-sound-off",
                            "Off",
                            !state.notification_sound,
                            p,
                            |s| s.set_notification_sound(false),
                        )),
                    p,
                ),
                settings_row(
                    "Compact keybindings",
                    "Prefer compact shortcut hints where supported.",
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(settings_choice_button(
                            "settings-keybindings-compact",
                            "Compact",
                            state.compact_keybindings,
                            p,
                            |s| s.set_compact_keybindings(true),
                        ))
                        .child(settings_choice_button(
                            "settings-keybindings-full",
                            "Full",
                            !state.compact_keybindings,
                            p,
                            |s| s.set_compact_keybindings(false),
                        )),
                    p,
                ),
            ];
            for action in KeybindingAction::ALL {
                let chord = state.keybinding_chord(action);
                let compact = state.compact_keybindings;
                let control = if state.keybinding_editing == Some(action) {
                    row()
                        .key(format!("keybinding-editor-{}", action.id()))
                        .items_center()
                        .gap(10.0)
                        .child(
                            row()
                                .key(format!("keybinding-remove-{}", action.id()))
                                .role("button")
                                .label(format!("Remove shortcut assignment for {}", action.title()))
                                .focusable(true)
                                .press_on_return()
                                .h(32.0)
                                .px(8.0)
                                .center()
                                .radius(7.0)
                                .fill(Color::TRANSPARENT)
                                .border(1.0, Color::TRANSPARENT)
                                .hover_fill(p.danger_bg)
                                .press_fill(p.danger_bg)
                                .on_press(move |s: &mut State| s.remove_keybinding(action))
                                .child(
                                    text("Remove assignment").font(SMALL_STRONG).color(p.danger),
                                ),
                        )
                        .child(
                            row()
                                .key(format!("keybinding-capture-{}", action.id()))
                                .role("status")
                                .label("Press keys to assign a shortcut")
                                .h(32.0)
                                .px(12.0)
                                .center()
                                .radius(8.0)
                                .fill(p.panel_alt)
                                .border(1.0, p.border_soft)
                                .child(text("Press keys").font(SMALL_STRONG).color(p.text)),
                        )
                } else {
                    let labels = keycaps::labels_for_chord(&chord, compact);
                    let label = if chord.trim().is_empty() {
                        format!("Assign shortcut for {}", action.title())
                    } else {
                        format!("Edit {} shortcut: {}", action.title(), labels.join(" "))
                    };
                    let mut trigger = row()
                        .key(format!("keybinding-keys-{}", action.id()))
                        .role("button")
                        .label(label)
                        .focusable(true)
                        .press_on_return()
                        .items_center()
                        .gap(6.0)
                        .h(32.0)
                        .px(7.0)
                        .radius(8.0)
                        .fill(Color::TRANSPARENT)
                        .border(1.0, Color::TRANSPARENT)
                        .hover_fill(p.hover)
                        .press_fill(p.selected)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut State| s.begin_keybinding_edit(action));
                    if chord.trim().is_empty() {
                        trigger =
                            trigger.child(text("Not assigned").font(SMALL).color(p.text_faint));
                    } else {
                        trigger = trigger.child(keycaps::from_chord(
                            p,
                            &chord,
                            if compact {
                                keycaps::Size::Sm
                            } else {
                                keycaps::Size::Md
                            },
                            keycaps::Tone::Row,
                            compact,
                        ));
                    }
                    trigger
                };
                rows.push(settings_row(
                    action.title(),
                    "Click the shortcut to edit it; conflicts with another action are rejected.",
                    control,
                    p,
                ));
            }
            if let Some(error) = &state.keybinding_error {
                rows.push(
                    text(error.clone())
                        .key("keybinding-error")
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                );
            }
            if let Some(status) = &state.keybinding_status {
                rows.push(
                    text(status.clone())
                        .key("keybinding-status")
                        .role("status")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.success),
                );
            }
            rows.push(settings_row(
                "Reset shortcuts",
                "Restore every global shortcut to its default.",
                agent_action_button("keybindings-reset-all", "Reset all", true, p, |s| {
                    s.reset_all_keybindings()
                }),
                p,
            ));
            col()
                .w_full()
                .gap(18.0)
                .child(settings_card(
                    "settings-card-keybindings",
                    "Keybindings & notifications",
                    rows,
                    p,
                ))
                .child(settings_notifications_card(state, p))
        }
        SettingsSection::LanguageBackup => {
            let mut rows = vec![
                settings_row(
                    "Language",
                    "Interface language preference (system follows the OS).",
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(settings_choice_button(
                            "settings-locale-system",
                            "System",
                            state.locale == "system",
                            p,
                            |s| s.set_locale("system"),
                        ))
                        .child(settings_choice_button(
                            "settings-locale-en",
                            "English",
                            state.locale == "en",
                            p,
                            |s| s.set_locale("en"),
                        ))
                        .child(settings_choice_button(
                            "settings-locale-pl",
                            "Polski",
                            state.locale == "pl",
                            p,
                            |s| s.set_locale("pl"),
                        )),
                    p,
                ),
                settings_row(
                    "Encrypted backup / vault",
                    "Prefer encrypted local backups; secrets never enter preferences.json.",
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(settings_choice_button(
                            "settings-backup-encrypted-on",
                            "Encrypted",
                            state.backup_encrypted,
                            p,
                            |s| s.set_backup_encrypted(true),
                        ))
                        .child(settings_choice_button(
                            "settings-backup-encrypted-off",
                            "Plain",
                            !state.backup_encrypted,
                            p,
                            |s| s.set_backup_encrypted(false),
                        )),
                    p,
                ),
            ];
            let mut backup_controls = col()
                .w_full()
                .max_w(430.0)
                .gap(6.0)
                .child(
                    text_input(
                        &state.backup_path_draft,
                        TextStyle::new(12.0, 400.0).lh(17.0).mono(),
                    )
                    .key("settings-backup-path")
                    .label("Backup path")
                    .placeholder("~/.config/hermes-rune/hermes-rune-backup.hrb", p.text_faint)
                    .single_line()
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .radius(8.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.backup_path_draft),
                )
                .child(
                    text_input(
                        &state.backup_passphrase_draft,
                        TextStyle::new(12.0, 400.0).lh(17.0).mono(),
                    )
                    .key("settings-backup-passphrase")
                    .label("Backup passphrase")
                    .placeholder("Passphrase (at least 8 characters)", p.text_faint)
                    .single_line()
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .radius(8.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_submit(|s: &mut State, _| s.export_encrypted_backup())
                    .on_edit(|s: &mut State| &mut s.backup_passphrase_draft),
                )
                .child(
                    text_input(
                        &state.backup_new_passphrase_draft,
                        TextStyle::new(12.0, 400.0).lh(17.0).mono(),
                    )
                    .key("settings-backup-new-passphrase")
                    .label("New backup passphrase")
                    .placeholder(
                        "New passphrase for rotation (at least 8 characters)",
                        p.text_faint,
                    )
                    .single_line()
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .radius(8.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| &mut s.backup_new_passphrase_draft),
                )
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .flex_wrap()
                        .child(agent_action_button(
                            "settings-backup-export",
                            "Export backup",
                            true,
                            p,
                            |s| s.export_encrypted_backup(),
                        ))
                        .child(agent_action_button(
                            "settings-backup-import",
                            "Import backup",
                            true,
                            p,
                            |s| s.import_encrypted_backup(),
                        ))
                        .child(agent_action_button(
                            "settings-backup-rotate",
                            "Rotate passphrase",
                            true,
                            p,
                            |s| s.rotate_backup_passphrase(),
                        )),
                );
            if let Some(error) = &state.backup_error {
                backup_controls = backup_controls.child(
                    text(error.clone())
                        .key("settings-backup-error")
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                );
            }
            if let Some(status) = &state.backup_status {
                backup_controls = backup_controls.child(
                    text(status.clone())
                        .key("settings-backup-status")
                        .role("status")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.success),
                );
            }
            rows.push(settings_row(
                "Encrypted backup export / import",
                "Exports only non-secret preferences (never tokens, cookies or headers) encrypted with the passphrase; the passphrase stays in memory and is cleared after use.",
                backup_controls,
                p,
            ));
            settings_card(
                "settings-card-language-backup",
                "Language & backup",
                rows,
                p,
            )
        }
        SettingsSection::PluginsBilling => {
            let rows = vec![
                settings_row(
                    "Plugins",
                    "Allow gateway plugin commands and desktop plugin requests.",
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(settings_choice_button(
                            "settings-plugins-on",
                            "Enabled",
                            state.plugins_enabled,
                            p,
                            |s| s.set_plugins_enabled(true),
                        ))
                        .child(settings_choice_button(
                            "settings-plugins-off",
                            "Disabled",
                            !state.plugins_enabled,
                            p,
                            |s| s.set_plugins_enabled(false),
                        )),
                    p,
                ),
                settings_row(
                    "Usage & billing alerts",
                    "Show budget and subscription usage alerts (credentials stay in memory).",
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(settings_choice_button(
                            "settings-usage-alerts-on",
                            "On",
                            state.usage_alerts,
                            p,
                            |s| s.set_usage_alerts(true),
                        ))
                        .child(settings_choice_button(
                            "settings-usage-alerts-off",
                            "Off",
                            !state.usage_alerts,
                            p,
                            |s| s.set_usage_alerts(false),
                        )),
                    p,
                ),
            ];
            settings_card(
                "settings-card-plugins-billing",
                "Plugins & billing",
                rows,
                p,
            )
        }
        SettingsSection::Operations => {
            let mut tabs = row().w_full().flex_wrap().items_center().gap(6.0);
            for module in hermes_protocol::operational_modules() {
                let selected = state.operations_module == *module;
                let id = module.id().to_owned();
                tabs = tabs.child(
                    el().key(format!("operations-module-{id}"))
                        .role("button")
                        .label(module.title().to_owned())
                        .focusable(true)
                        .press_on_return()
                        .px(10.0)
                        .py(6.0)
                        .radius(8.0)
                        .fill(if selected { p.accent } else { p.panel_alt })
                        .border(1.0, if selected { p.accent } else { p.border_soft })
                        .hover_fill(if selected { p.accent } else { p.hover })
                        .on_press(move |s: &mut State| {
                            let module =
                                hermes_protocol::operational_module(&id).unwrap_or_default();
                            s.select_operations_module(module);
                        })
                        .child(
                            text(module.title().to_owned())
                                .font(SMALL_STRONG)
                                .color(if selected { p.accent_text } else { p.text }),
                        ),
                );
            }
            let mut body = col()
                .w_full()
                .min_w(0.0)
                .px(18.0)
                .py(16.0)
                .gap(8.0)
                .child(tabs)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(agent_action_button(
                            "operations-refresh",
                            "Refresh",
                            !state.operations_loading && !state.demo,
                            p,
                            |s| s.refresh_operations_module(),
                        ))
                        .child(
                            text(format!(
                                "{} — {}",
                                state.operations_module.title(),
                                state.operations_module.description()
                            ))
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted),
                        ),
                );
            if let Some(action) = state.operations_action_confirm {
                body = body.child(
                    col()
                        .key("operations-confirm-card")
                        .w_full()
                        .min_w(0.0)
                        .gap(5.0)
                        .px(10.0)
                        .py(8.0)
                        .radius(8.0)
                        .fill(p.danger_bg)
                        .border(1.0, p.danger)
                        .child(
                            text(format!("Confirm {}?", action.title()))
                                .w_full()
                                .wrap()
                                .font(SMALL_STRONG)
                                .color(p.danger),
                        )
                        .child(
                            text(
                                action
                                    .warning()
                                    .unwrap_or(
                                        "This action changes gateway state and cannot be undone.",
                                    )
                                    .to_owned(),
                            )
                            .w_full()
                            .wrap()
                            .font(SMALL)
                            .color(p.danger),
                        )
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap(5.0)
                                .child(
                                    mini_action_button(
                                        "operations-confirm-execute",
                                        &format!("Confirm {}", action.title()),
                                        p,
                                    )
                                    .on_press(|s: &mut State| s.confirm_operations_action()),
                                )
                                .child(
                                    mini_action_button("operations-confirm-cancel", "Cancel", p)
                                        .on_press(|s: &mut State| {
                                            s.cancel_operations_action_confirm()
                                        }),
                                ),
                        )
                        .on_escape(|s: &mut State, _tx: &mut rune::Tx| {
                            s.cancel_operations_action_confirm()
                        }),
                );
            }
            let actions = hermes_protocol::operation_actions(state.operations_module);
            if !actions.is_empty() {
                let empty_draft = TextEdit::new("");
                let mut panel = col().key("operations-actions").w_full().gap(8.0);
                for action in actions.iter().copied() {
                    let mut card = col()
                        .key(format!("operations-action-card-{}", action.id()))
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .px(12.0)
                        .py(10.0)
                        .radius(10.0)
                        .fill(p.panel_alt)
                        .border(1.0, p.border_soft)
                        .child(
                            text(action.title().to_owned())
                                .font(SMALL_STRONG)
                                .color(p.text),
                        );
                    if let Some(warning) = action.warning() {
                        card = card.child(
                            text(warning.to_owned())
                                .w_full()
                                .wrap()
                                .font(SMALL)
                                .color(p.danger),
                        );
                    }
                    for field in action.fields() {
                        let draft = state
                            .operations_action_draft(action, field.key)
                            .unwrap_or(&empty_draft);
                        let mut input = text_input(draft, TextStyle::new(12.0, 400.0).lh(17.0))
                            .key(format!("operations-field-{}-{}", action.id(), field.key))
                            .label(field.label)
                            .placeholder(field.placeholder, p.text_faint)
                            .color(p.text)
                            .selection_color(p.selection)
                            .w_full()
                            .h(if field.multiline { 64.0 } else { 32.0 })
                            .px(8.0)
                            .radius(8.0)
                            .fill(p.panel)
                            .border(1.0, p.border_soft)
                            .focus_border(p.accent)
                            .on_edit(move |s: &mut State| {
                                s.operations_action_draft_mut(action, field.key)
                            });
                        if !field.multiline {
                            input = input.single_line().on_submit(move |s: &mut State, _| {
                                s.begin_operations_action(action)
                            });
                        }
                        card = card
                            .child(text(field.label.to_owned()).font(SMALL).color(p.text_muted))
                            .child(input);
                    }
                    card = card.child(row().w_full().items_center().gap(6.0).child(
                        agent_action_button(
                            &format!("operations-action-{}", action.id()),
                            action.title(),
                            !state.operations_action_busy,
                            p,
                            move |s| s.begin_operations_action(action),
                        ),
                    ));
                    panel = panel.child(card);
                }
                body = body.child(panel);
            }
            if let Some(error) = &state.operations_action_error {
                body = body.child(
                    text(error.clone())
                        .key("operations-action-error")
                        .role("alert")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                );
            }
            if let Some(note) = &state.operations_action_note {
                body = body.child(
                    text(note.clone())
                        .key("operations-action-note")
                        .role("status")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.success),
                );
            }
            if let Some(result) = &state.operations_action_result {
                let rendered =
                    serde_json::to_string_pretty(result).unwrap_or_else(|_| result.to_string());
                body = body.child(
                    text(clip(&rendered, 3000))
                        .key("operations-action-result")
                        .w_full()
                        .wrap()
                        .selectable(true)
                        .font(CODE)
                        .color(p.text_muted),
                );
            }
            if state.operations_module == hermes_protocol::OperationalModule::Logs {
                let mut limits = row().w_full().items_center().flex_wrap().gap(6.0).child(
                    text("Logs per page".to_owned())
                        .font(SMALL)
                        .color(p.text_muted),
                );
                for limit in hermes_protocol::OPERATION_LOGS_PAGE_SIZES {
                    limits = limits.child(settings_choice_button(
                        &format!("operations-logs-limit-{limit}"),
                        &limit.to_string(),
                        state.operations_logs_limit == limit,
                        p,
                        move |s: &mut State| s.set_operations_logs_limit(limit),
                    ));
                }
                body = body.child(limits).child(
                    row()
                        .w_full()
                        .items_center()
                        .flex_wrap()
                        .gap(6.0)
                        .child(agent_action_button(
                            "operations-logs-prev",
                            "Previous",
                            state.operations_has_prev_logs_page() && !state.operations_loading,
                            p,
                            |s| s.operations_logs_prev_page(),
                        ))
                        .child(agent_action_button(
                            "operations-logs-next",
                            "Next",
                            state.operations_has_next_logs_page() && !state.operations_loading,
                            p,
                            |s| s.operations_logs_next_page(),
                        ))
                        .child(
                            text(format!(
                                "Page offset {} · page size {}",
                                state.operations_logs_offset, state.operations_logs_limit
                            ))
                            .key("operations-logs-offset")
                            .font(SMALL)
                            .color(p.text_muted),
                        ),
                );
            }
            if state.operations_loading {
                body = body.child(
                    text("Loading operational data…")
                        .key("operations-loading")
                        .w_full()
                        .wrap()
                        .font(BODY)
                        .color(p.text_muted),
                );
            } else if let Some(error) = &state.operations_error {
                body = body.child(
                    text(error.clone())
                        .key("operations-error")
                        .w_full()
                        .wrap()
                        .font(SMALL)
                        .color(p.danger),
                );
            } else if let Some(data) = &state.operations_data {
                if state.operations_module == hermes_protocol::OperationalModule::Cron {
                    body = body.child(operations_cron_panel(data, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::UsageBilling {
                    let sections = state.usage_billing.clone().unwrap_or_else(|| {
                        crate::state::UsageBillingSections::from_operations_value(data)
                    });
                    body = body.child(operations_usage_billing_panel(&sections, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::Logs {
                    body = body.child(operations_logs_panel(state, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::Messaging {
                    body = body.child(operations_messaging_panel(state, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::Capabilities {
                    body = body.child(operations_capabilities_panel(state, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::Webhooks {
                    body = body.child(operations_webhooks_panel(state, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::Inbox {
                    body = body.child(operations_inbox_panel(state, p));
                }
                if state.operations_module == hermes_protocol::OperationalModule::Starmap {
                    body = body.child(operations_starmap_panel(state, p));
                }
                // The Inbox panel replaces the raw JSON; other modules keep it below their panel.
                let rendered =
                    serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string());
                if !matches!(
                    state.operations_module,
                    hermes_protocol::OperationalModule::Inbox
                        | hermes_protocol::OperationalModule::Starmap
                ) {
                    let empty = data.is_null()
                        || data.as_array().is_some_and(|items| items.is_empty())
                        || data.as_object().is_some_and(|map| map.is_empty());
                    body = body.child(
                        text(if empty {
                            "No data reported by this module.".to_owned()
                        } else {
                            clip(&rendered, 6000)
                        })
                        .key(if empty {
                            "operations-empty"
                        } else {
                            "operations-content"
                        })
                        .w_full()
                        .wrap()
                        .selectable(true)
                        .font(CODE)
                        .color(p.text_muted),
                    );
                }
            } else {
                body = body.child(
                    text("Press Refresh to load this module.")
                        .key("operations-empty")
                        .w_full()
                        .wrap()
                        .font(BODY)
                        .color(p.text_faint),
                );
            }
            settings_card("settings-card-operations", "Operations", vec![body], p)
        }
        SettingsSection::Billing => {
            let mut rows = vec![
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(agent_action_button(
                        "billing-refresh",
                        "Refresh billing",
                        !state.billing_loading,
                        p,
                        |s| s.refresh_billing_page(),
                    ))
                    .child(
                        text("Token usage, costs, credits and subscriptions from the gateway usage/billing module.")
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted),
                    ),
            ];
            if !state.billing_loading
                && state.billing_error.is_none()
                && let Some(data) = &state.billing_data
            {
                let sections = state.usage_billing.clone().unwrap_or_else(|| {
                    crate::state::UsageBillingSections::from_operations_value(data)
                });
                rows.push(operations_usage_billing_panel(&sections, p));
            }
            rows.push(operational_page_rows(
                "billing",
                state.billing_loading,
                &state.billing_error,
                &state.billing_data,
                p,
            ));
            settings_card(
                "settings-card-billing",
                "Billing & usage",
                rows.into_iter().map(settings_card_body).collect(),
                p,
            )
        }
        SettingsSection::System => {
            let rows = vec![
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(agent_action_button(
                        "system-refresh",
                        "Refresh system",
                        !state.system_loading,
                        p,
                        |s| s.refresh_system_page(),
                    ))
                    .child(
                        text("Gateway runtime capabilities, logs and session map from the operational modules.")
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap()
                            .font(SMALL)
                            .color(p.text_muted),
                    ),
                operational_page_rows(
                    "system",
                    state.system_loading,
                    &state.system_error,
                    &state.system_data,
                    p,
                ),
            ];
            settings_card(
                "settings-card-system",
                "System & gateway",
                rows.into_iter().map(settings_card_body).collect(),
                p,
            )
        }
        SettingsSection::Privacy => {
            let prefs_path = crate::preferences::default_path()
                .map(|path| clip(&path.display().to_string(), 72))
                .unwrap_or_else(|| "(config directory unavailable)".to_owned());
            let cleanup = row()
                .items_center()
                .gap(8.0)
                .flex_wrap()
                .child(agent_action_button(
                    "settings-clear-media",
                    "Clear media cache",
                    true,
                    p,
                    |s| s.clear_media_cache(),
                ))
                .child(agent_action_button(
                    "settings-reset-preferences",
                    "Reset saved preferences",
                    true,
                    p,
                    |s| s.reset_saved_preferences(),
                ));
            settings_card(
                "settings-card-privacy",
                "Privacy & data",
                vec![
                    settings_row(
                        "Preferences file",
                        "Only non-secret UI preferences are written to this file.",
                        settings_value(prefs_path, p),
                        p,
                    ),
                    settings_row(
                        "Media cache",
                        "Decoded images are cached in memory for this run.",
                        settings_value(format!("{} item(s)", state.media.len()), p),
                        p,
                    ),
                    settings_row(
                        "Secrets",
                        "Passwords, cookies, tickets and tokens are never written to preferences or displayed.",
                        row()
                            .items_center()
                            .gap(6.0)
                            .child(text("In memory only").font(SMALL_STRONG).color(p.success)),
                        p,
                    ),
                    settings_row(
                        "Markdown HTML policy",
                        crate::markdown::HTML_POLICY,
                        settings_value(
                            format!(
                                "{} tags / {} attrs allowed",
                                crate::markdown::HTML_ALLOWED_TAGS.len(),
                                crate::markdown::HTML_ALLOWED_ATTRS.len()
                            ),
                            p,
                        ),
                        p,
                    ),
                    settings_row(
                        "Local data",
                        "Clear decoded images or reset every non-secret preference stored on this machine.",
                        cleanup,
                        p,
                    ),
                ],
                p,
            )
        }
    };

    let header = row()
        .w_full()
        .items_start()
        .gap(16.0)
        .px(40.0)
        .pt(28.0)
        .pb(20.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text("Settings")
                        .key("settings-title")
                        .font(PAGE_TITLE)
                        .color(p.text),
                )
                .child(
                    text("Customize appearance, agent action previews, connection, updates and local data.")
                        .w_full()
                        .wrap()
                        .font(BODY)
                        .color(p.text_muted),
                ),
        )
        .child(
            text("Changes save immediately")
                .font(SMALL)
                .color(p.text_faint),
        );

    let main = col()
        .key("settings-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(p.bg)
        .child(header)
        .child(
            col()
                .key("settings-content-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    col()
                        .key("settings-content")
                        .w_full()
                        .px(40.0)
                        .pb(32.0)
                        .child(content),
                )
                .scroll_bar_styled(avatar_scroll_bar(p)),
        );

    row()
        .key("settings-panel")
        .mount_whole()
        .transition(Transition::none())
        .role("dialog")
        .labelled_by("settings-title")
        .w_full()
        .h_full()
        .fill(p.bg)
        .modal(true, State::close_settings)
        .on_escape(|s: &mut State, _tx: &mut rune::Tx| {
            if s.keybinding_editing.is_some() {
                s.cancel_keybinding_edit();
            } else {
                s.close_settings();
            }
        })
        .child(sidebar)
        .child(main)
}

fn completion_popover(state: &State, p: &Palette) -> Option<El> {
    let completion = &state.completion;
    if !completion.open {
        return None;
    }
    let title = match completion.trigger {
        Some(CompletionTrigger::Slash) => "Commands",
        Some(CompletionTrigger::At) => "References",
        Some(CompletionTrigger::History) => "History",
        None => "Suggestions",
    };
    let title = if completion.query.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {}", completion.query)
    };

    let count = completion.items.len();
    let selected = completion.selected_index().unwrap_or(0);
    let counter = completion
        .selected_item()
        .map(|_| format!("{}/{}", selected + 1, count))
        .unwrap_or_default();

    let mut list = col().key("completion-list").w_full().gap(2.0);
    if completion.loading && completion.items.is_empty() {
        list = list.child(
            row()
                .key("completion-loading")
                .w_full()
                .items_center()
                .px(10.0)
                .py(8.0)
                .child(text("Loading suggestions…").font(SMALL).color(p.text_muted)),
        );
    } else if let Some(error) = completion.error.as_ref() {
        list = list.child(
            row()
                .key("completion-error")
                .w_full()
                .items_center()
                .px(10.0)
                .py(8.0)
                .child(text(error.clone()).font(SMALL).color(p.danger).wrap()),
        );
    } else if completion.items.is_empty() {
        list = list.child(
            row()
                .key("completion-empty")
                .w_full()
                .items_center()
                .px(10.0)
                .py(8.0)
                .child(text("No matches").font(SMALL).color(p.text_muted)),
        );
    } else {
        for (index, item) in completion.items.iter().enumerate() {
            let is_selected = index == selected;
            let label = item.label().to_owned();
            let meta = item.meta.clone();
            let kind = item.kind.clone();
            let accessibility_label = format!("{} {}", item.label(), item.meta).trim().to_owned();
            list = list.child(
                row()
                    .key(format!("completion-item-{index}"))
                    .role("option")
                    .label(accessibility_label)
                    .checked(is_selected)
                    .position_in_set(index + 1, count)
                    .focusable(false)
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .min_h(34.0)
                    .px(10.0)
                    .py(5.0)
                    .radius(8.0)
                    .fill(if is_selected { p.accent_soft } else { p.panel })
                    .border(1.0, if is_selected { p.accent } else { p.border_soft })
                    .hover_fill(p.hover)
                    .on_press(move |s: &mut State| {
                        if index < s.completion.items.len() {
                            s.completion.selected = index;
                            s.completion_accept_selected();
                        }
                    })
                    .child(
                        text(label)
                            .font(if is_selected { SMALL_STRONG } else { SMALL })
                            .color(if is_selected { p.accent } else { p.text })
                            .shrink()
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(el().grow(1.0))
                    .child(if let Some(kind) = kind {
                        text(kind).font(SMALL_REGULAR).color(p.text_faint)
                    } else {
                        text("")
                    })
                    .child(
                        text(meta)
                            .font(SMALL_REGULAR)
                            .color(p.text_faint)
                            .shrink()
                            .min_w(0.0)
                            .truncate(),
                    ),
            );
        }
    }

    Some(
        col()
            .key("completion-popover")
            .role("listbox")
            .labelled_by("completion-title")
            .w(520.0)
            .padding(8.0)
            .gap(6.0)
            .radius(13.0)
            .fill(p.panel)
            .border(1.0, p.border)
            .shadow(
                16.0,
                30.0,
                Color {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.42,
                },
            )
            .anchored("composer-shell", Side::Top, Align::Start, 8.0)
            .on_escape(|s: &mut State, _tx: &mut rune::Tx| s.close_completions())
            .child(
                row()
                    .key("completion-title")
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .px(4.0)
                    .pt(2.0)
                    .child(text(title).font(SMALL_STRONG).color(p.text_muted))
                    .child(el().grow(1.0))
                    .child(text(counter).font(SMALL_REGULAR).color(p.text_faint))
                    .child(text("Esc close").font(SMALL_REGULAR).color(p.text_faint)),
            )
            .child(
                col()
                    .key("completion-list-scroll")
                    .w_full()
                    .max_h(280.0)
                    .radius(10.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .padding(2.0)
                    .child(list)
                    .scroll_bar_styled(avatar_scroll_bar(p)),
            )
            .child(
                row().w_full().px(4.0).pb(2.0).child(
                    text("↑↓ navigate · Enter/Tab insert · Esc close")
                        .font(SMALL_REGULAR)
                        .color(p.text_faint),
                ),
            ),
    )
}

/// Footer keyboard hint size, chosen from the composer width (HER-240).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerHint {
    Full,
    Short,
    Hidden,
}

/// Measured footer widths in points at the default model (HER-240): the attach, screenshot, model
/// and options pills with their gaps, the full and short keyboard hints, and a per-character
/// estimate for the status text (`Demo mode` measures about 69 points).
const COMPOSER_CONTROLS_W: f32 = 456.0;
const COMPOSER_HINT_FULL_W: f32 = 276.0;
const COMPOSER_HINT_SHORT_W: f32 = 76.0;
const COMPOSER_STATUS_CHAR_W: f32 = 8.0;
const COMPOSER_GAP_W: f32 = 8.0;
/// Horizontal inset of the controls row inside the composer frame (8 px on each side).
const COMPOSER_INSET_W: f32 = 16.0;

/// Status text shown at the end of the footer, empty when there is none.
fn composer_status_text(state: &State) -> &'static str {
    if state.busy {
        if state.can_stop {
            "Turn in progress"
        } else {
            "Starting turn…"
        }
    } else if state.drop_hover {
        "Drop files to attach"
    } else if state.demo {
        "Demo mode"
    } else {
        ""
    }
}

/// Picks the largest keyboard hint whose row still fits on one line with the controls and status.
pub(crate) fn composer_hint_mode(composer_width: f32, status: &str) -> ComposerHint {
    let status_w = if status.is_empty() {
        0.0
    } else {
        status.chars().count() as f32 * COMPOSER_STATUS_CHAR_W + COMPOSER_GAP_W
    };
    let fixed = COMPOSER_INSET_W + COMPOSER_CONTROLS_W + status_w;
    let fits = |hint_w: f32| fixed + hint_w + COMPOSER_GAP_W <= composer_width;
    if fits(COMPOSER_HINT_FULL_W) {
        ComposerHint::Full
    } else if fits(COMPOSER_HINT_SHORT_W) {
        ComposerHint::Short
    } else {
        ComposerHint::Hidden
    }
}

/// Footer row under the composer: attach, screenshot, model and options, the keyboard hint sized
/// by the composer width, and the status text (HER-240).
fn composer_controls(state: &State, p: &Palette) -> El {
    let controls = row()
        .key("composer-controls")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .px(2.0)
        .pt(2.0)
        .child(attach_button(state, p))
        .child(screenshot_button(state, p))
        .child(model_pill(state, p))
        .child(options_pill(state, p))
        .child(el().grow(1.0));
    let mode = composer_hint_mode(p.composer_width, composer_status_text(state));
    let controls = match composer_shortcut_hints(state, p, mode) {
        Some(hint) => controls.child(hint),
        None => controls,
    };
    controls.child(
        text(composer_status_text(state))
            .font(SMALL)
            .color(if state.busy { p.accent } else { p.text_faint }),
    )
}

fn keycap_labels(tokens: &[&str], compact: bool) -> Vec<String> {
    tokens
        .iter()
        .map(|token| keycaps::label_for_token(token, compact))
        .collect()
}

fn composer_shortcut_hints(state: &State, p: &Palette, mode: ComposerHint) -> Option<El> {
    let compact = state.compact_keybindings;
    let size = keycaps::Size::Sm;
    let tone = keycaps::Tone::Row;
    let label = |text_value: &str| text(text_value.to_owned()).font(SMALL).color(p.text_faint);
    let mut row_el = row()
        .key("composer-shortcut-hints")
        .role("status")
        .items_center()
        .gap(5.0);
    match mode {
        ComposerHint::Full => {
            row_el = row_el
                .label(if compact {
                    "⌃ Enter sends, ⇧ Enter or ⌃ J inserts a newline"
                } else {
                    "Enter sends, Shift Enter or Ctrl J inserts a newline"
                })
                .child(keycaps::chord(
                    p,
                    keycap_labels(&["Enter"], compact),
                    size,
                    tone,
                ))
                .child(label("send"))
                .child(label("·"))
                .child(keycaps::chord(
                    p,
                    keycap_labels(&["Shift", "Enter"], compact),
                    size,
                    tone,
                ))
                .child(label("/"))
                .child(keycaps::chord(
                    p,
                    keycap_labels(&["Ctrl", "J"], compact),
                    size,
                    tone,
                ))
                .child(label("newline"));
        }
        ComposerHint::Short => {
            row_el = row_el
                .label("Enter sends")
                .child(keycaps::chord(
                    p,
                    keycap_labels(&["Enter"], compact),
                    size,
                    tone,
                ))
                .child(label("send"));
        }
        ComposerHint::Hidden => return None,
    }
    Some(row_el)
}

fn palette_shortcut_footer(state: &State, p: &Palette) -> El {
    let compact = state.compact_keybindings;
    let size = keycaps::Size::Sm;
    let tone = keycaps::Tone::Quiet;
    let label = |value: &str| text(value.to_owned()).font(SMALL).color(p.text_faint);
    row()
        .key("palette-footer-shortcuts")
        .role("status")
        .label("Up and Down or Tab navigate, Enter runs, Esc closes")
        .items_center()
        .gap(4.0)
        .child(keycaps::chord(p, ["↑", "↓"], size, tone))
        .child(label("/"))
        .child(keycaps::cap(
            p,
            &keycaps::label_for_token("Tab", compact),
            size,
            tone,
        ))
        .child(label("navigate ·"))
        .child(keycaps::cap(
            p,
            &keycaps::label_for_token("Enter", compact),
            size,
            tone,
        ))
        .child(label("run ·"))
        .child(keycaps::cap(
            p,
            &keycaps::label_for_token("Esc", compact),
            size,
            tone,
        ))
        .child(label("close"))
}

fn prompt_suggestion_placeholder(text: &str) -> String {
    const MAX_CHARS: usize = 400;
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn composer_suggestion_hint(state: &State, p: &Palette) -> El {
    row()
        .key("composer-prompt-suggestion-hint")
        .role("button")
        .label("Accept suggestion")
        .focusable(false)
        .preserve_focus_on_press(true)
        .h(24.0)
        .px(7.0)
        .center()
        .radius(6.0)
        .fill(p.accent_soft)
        .border(1.0, p.accent)
        .hover_fill(p.hover)
        .press_fill(p.selected)
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            if s.accept_active_prompt_suggestion() {
                tx.focus("composer", true);
                tx.instant();
            }
        })
        .child(
            keycaps::cap(
                p,
                &keycaps::label_for_token("Tab", state.compact_keybindings),
                keycaps::Size::Sm,
                keycaps::Tone::Outline,
            )
            .key("composer-suggestion-keycap"),
        )
}

fn composer(state: &State, p: &Palette) -> El {
    let input_enabled = (state.phase == Phase::Ready || state.demo) && !state.loading_history;
    let prompt_suggestion = state
        .active_prompt_suggestion()
        .map(prompt_suggestion_placeholder);
    let has_prompt_suggestion = prompt_suggestion.is_some();
    let placeholder = prompt_suggestion.unwrap_or_else(|| "Message Hermes…".to_owned());
    let field = text_input(&state.draft, crate::history_ghost::COMPOSER_TEXT)
        .key("composer")
        .label("Message Hermes")
        .placeholder(placeholder, p.text_faint)
        .color(p.text)
        .selection_color(p.selection)
        .w_full()
        .min_w(0.0)
        .min_h(44.0)
        .px(8.0)
        .py(7.0)
        .disabled(!input_enabled)
        .autofocus()
        .on_input_key(|s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx| {
            if is_ctrl_f(event) {
                s.open_transcript_search();
                tx.focus("transcript-search-input", true);
                tx.instant();
                return true;
            }
            if is_ctrl_j(event) {
                s.draft.insert("\n");
                s.close_completions();
                tx.instant();
                return true;
            }
            let bare = event.mods == rune::Mods::default();
            if s.completion.open && bare {
                match event.key {
                    rune::Key::Down => {
                        s.completion_move(1);
                        tx.instant();
                        return true;
                    }
                    rune::Key::Up => {
                        s.completion_move(-1);
                        tx.instant();
                        return true;
                    }
                    rune::Key::Tab => {
                        if !s.completion.items.is_empty() {
                            s.completion_accept_selected();
                        } else {
                            s.close_completions();
                        }
                        tx.instant();
                        return true;
                    }
                    rune::Key::Enter => {
                        if !s.completion.items.is_empty() {
                            if s.completion_selected_matches_token() {
                                s.close_completions();
                                if s.busy {
                                    s.queue_current();
                                } else {
                                    s.send();
                                }
                                tx.instant();
                                return true;
                            }
                            s.completion_accept_selected();
                            tx.instant();
                            return true;
                        }
                        s.close_completions();
                        return false;
                    }
                    rune::Key::Escape => {
                        s.close_completions();
                        tx.instant();
                        return true;
                    }
                    _ => {}
                }
            } else if bare && event.key == rune::Key::Up && s.draft.text.trim().is_empty() {
                s.open_history_completions();
                if s.completion.open {
                    tx.instant();
                    return true;
                }
            }
            if bare
                && !s.completion.open
                && !s.draft.is_composing()
                && s.active_prompt_suggestion().is_some()
            {
                if matches!(event.key, rune::Key::Tab | rune::Key::Right)
                    && s.accept_active_prompt_suggestion()
                {
                    tx.instant();
                    return true;
                }
                if event.key == rune::Key::Escape && s.dismiss_active_prompt_suggestion() {
                    tx.instant();
                    return true;
                }
            }
            if bare
                && matches!(
                    event.key,
                    rune::Key::Tab | rune::Key::Right | rune::Key::End
                )
                && let Some(suffix) = s.composer_history_ghost()
                && s.accept_composer_history_ghost(&suffix)
            {
                tx.instant();
                return true;
            }
            s.schedule_completion_refresh();
            false
        })
        .on_edit(|s: &mut State| &mut s.draft)
        .on_input_change(|s: &mut State, _tx: &mut rune::Tx| {
            s.schedule_completion_refresh();
        })
        .on_input_selection(|s: &mut State, _tx: &mut rune::Tx| {
            s.schedule_completion_refresh();
        })
        .on_submit(|s: &mut State, _| {
            if s.busy {
                s.queue_current();
            } else {
                s.send();
            }
        })
        .on_input_paste(
            |s: &mut State, content: &rune::ClipboardContent, tx: &mut rune::Tx| {
                if s.busy {
                    return false;
                }
                let mut handled = false;
                if let Some(image) = content.image() {
                    s.add_pasted_image(image.png().to_vec());
                    handled = true;
                }
                if !content.files().is_empty() {
                    s.add_attachment_paths(content.files());
                    handled = true;
                }
                if handled {
                    s.schedule_completion_refresh();
                    tx.instant();
                }
                handled
            },
        )
        .on_layout_tx(|s: &mut State, rect: [f32; 4], tx: &mut rune::Tx| {
            if s.set_composer_field_size([rect[2], rect[3]]) {
                tx.instant();
            }
        });

    // Grows with wrapped lines up to 7 (about 150 pt), then scrolls; the offset feeds the ghost
    // (HER-290). `auto_grow` lifts the offset handler onto its scroll viewport.
    let scroll_y = state.composer_scroll_y.clone();
    let field = rune::auto_grow(
        field.on_scroll_offset(move |pos: rune::ScrollPos| {
            scroll_y.set(pos.offset[1]);
        }),
        1,
        7,
    );
    // The ghost is clipped to the field and moved with its scroll offset (HER-290).
    let mut composer_field = col()
        .key("composer-field")
        .grow(1.0)
        .min_w(0.0)
        .clip_rounded(0.0)
        .child(field);
    if let Some(suffix) = state.composer_history_ghost() {
        let scroll_offset = state.composer_scroll_y.get();
        use crate::history_ghost::{COMPOSER_PAD_X, COMPOSER_PAD_Y, COMPOSER_TEXT};
        let draft_len = state.draft.text.len();
        let mut full = String::with_capacity(draft_len + suffix.len());
        full.push_str(&state.draft.text);
        full.push_str(&suffix);
        let full_len = full.len();
        composer_field = composer_field.child(
            text(full)
                .key("composer-history-ghost")
                .font(COMPOSER_TEXT)
                .wrap()
                .w(state.composer_field_size[0])
                .px(COMPOSER_PAD_X)
                .py(COMPOSER_PAD_Y)
                .color(p.text_faint)
                .spans([
                    Span::new(0, draft_len).color(Color::TRANSPARENT),
                    Span::new(draft_len, full_len).color(p.text_faint),
                ])
                .absolute(0.0, -scroll_offset)
                .inert()
                .a11y_hidden(),
        );
    }

    let action: El = if state.busy {
        let mut actions = row().items_center().gap(6.0);
        if state.can_stop {
            actions = actions.child(button("stop", "Stop", p, ButtonKind::Danger, true, |s| {
                s.stop()
            }));
        }
        actions = actions
            .child(button(
                "steer",
                "Steer",
                p,
                ButtonKind::Secondary,
                state.can_steer(),
                |s| s.steer_current(),
            ))
            .child(button(
                "queue",
                "Queue",
                p,
                ButtonKind::Primary,
                state.can_queue(),
                |s| s.queue_current(),
            ));
        actions
    } else {
        button(
            "send",
            "Send",
            p,
            ButtonKind::Primary,
            state.can_send(),
            |s| s.send(),
        )
    };

    let mut shell = col()
        .key("composer-shell")
        .w_full()
        .gap(4.0)
        .px(8.0)
        .py(8.0)
        .radius(15.0)
        .fill(p.panel)
        .border(1.0, if state.drop_hover { p.accent } else { p.border });

    if state.editing.is_some() {
        let mut banner = row()
            .key("edit-banner")
            .w_full()
            .items_center()
            .gap(8.0)
            .px(8.0)
            .py(5.0)
            .radius(8.0)
            .fill(p.accent_soft)
            .border(1.0, p.accent)
            .child(text("Editing message").font(SMALL_STRONG).color(p.accent))
            .child(
                text("Send replaces this turn and later replies")
                    .font(SMALL)
                    .color(p.text_muted)
                    .grow(1.0),
            );
        banner = banner.child(
            entry_action_button("edit-cancel".to_owned(), "Cancel", p)
                .on_press(|s: &mut State| s.cancel_edit()),
        );
        shell = shell.child(banner);
    }

    if let Some(feedback) = screenshot_feedback(state, p) {
        shell = shell.child(feedback);
    }

    if !state.attachments.is_empty() {
        let mut strip = row()
            .key("composer-attachments")
            .w_full()
            .flex_wrap()
            .gap(6.0)
            .px(2.0)
            .pt(2.0);
        for attachment in &state.attachments {
            strip = strip.child(attachment_chip(attachment, state, p));
        }
        shell = shell.child(strip);
    }

    let mut input_row = row().w_full().items_end().gap(8.0).child(composer_field);
    if has_prompt_suggestion {
        input_row = input_row.child(composer_suggestion_hint(state, p));
    }
    shell = shell
        .child(input_row.child(action))
        .child(composer_controls(state, p));

    let mut column = col().w_full().max_w(chat_panel_max_width(state)).gap(6.0);
    if let Some(banner) = update_banner(state, p) {
        column = column.child(banner);
    }
    if let Some(banner) = whats_new_banner(state, p) {
        column = column.child(banner);
    }
    if let Some(panel) = queue_panel(state, p) {
        column = column.child(panel);
    }
    col()
        .key("composer-area")
        .instant_changes()
        .w_full()
        .items_center()
        .px(24.0)
        .pt(10.0)
        .pb(12.0)
        .fill(p.bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border_soft)
        .child(column.child(shell))
}

#[derive(Clone, Copy)]
enum QueueButtonKind {
    Primary,
    Secondary,
    Danger,
}

fn queue_button(
    key: String,
    label: &str,
    p: &Palette,
    kind: QueueButtonKind,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let (fill, hover, fg, border) = match kind {
        QueueButtonKind::Primary => (p.accent, p.accent, p.accent_text, p.accent),
        QueueButtonKind::Secondary => (p.panel, p.hover, p.text, p.border_soft),
        QueueButtonKind::Danger => (p.danger_bg, p.danger_bg, p.danger, p.danger),
    };
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .press_on_return()
        .h(26.0)
        .px(9.0)
        .center()
        .radius(7.0)
        .fill(fill)
        .border(1.0, border)
        .hover_fill(hover)
        .press_fill(p.selected)
        .on_press(move |s: &mut State| on_press(s))
        .child(text(label).font(SMALL_STRONG).color(fg))
}

fn queue_panel(state: &State, p: &Palette) -> Option<El> {
    let visible = state.visible_queued_admissions();
    if visible.is_empty() && !state.queue_held && state.queue_edit.is_none() {
        return None;
    }
    let has_unknown = visible.iter().any(|entry| entry.is_unknown());
    let paused = state.queue_held || has_unknown;
    let count = visible.len();
    let mut panel = col()
        .key("queue-panel")
        .instant_changes()
        .role("region")
        .label("Queued messages")
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(8.0)
        .radius(12.0)
        .fill(p.panel)
        .border(1.0, if paused { p.warning } else { p.border_soft });

    let mut header = row()
        .key("queue-header")
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(if paused {
                format!("Queue paused ({count})")
            } else {
                format!("Queued ({count})")
            })
            .key("queue-count")
            .font(SMALL_STRONG)
            .color(if paused { p.warning } else { p.text_muted }),
        );
    if state.queue_held {
        header = header.child(queue_button(
            "queue-resume".to_owned(),
            "Resume queue",
            p,
            QueueButtonKind::Primary,
            |s: &mut State| s.resume_queued_prompts(),
        ));
    }
    panel = panel.child(header);

    if paused {
        panel = panel.child(
            text("Queue paused until you resume or discard the lost turn.")
                .key("queue-paused")
                .w_full()
                .wrap()
                .font(SMALL)
                .color(p.warning),
        );
    }

    for entry in &visible {
        let id = entry.admission_id.as_str();
        let unknown = entry.is_unknown();
        let preview = if entry.text.trim().is_empty() {
            "(no text)".to_owned()
        } else {
            entry.text.trim().to_owned()
        };
        let mut info = row().w_full().items_center().gap(6.0);
        if unknown {
            info = info.child(
                text("Lost turn")
                    .key(format!("queue-lost-{id}"))
                    .font(SMALL_STRONG)
                    .color(p.warning),
            );
        }
        info = info.child(
            text(preview)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(SMALL)
                .color(if unknown { p.text_muted } else { p.text }),
        );
        if let Some(hold) = &entry.detached_hold {
            info = info.child(
                text(format!(
                    "Held execution check in {:.0}s",
                    hold.remaining_s.max(0.0)
                ))
                .key(format!("queue-hold-{id}"))
                .font(SMALL_REGULAR)
                .color(p.warning),
            );
        }
        if entry.automation {
            info = info.child(
                text("automatic")
                    .key(format!("queue-auto-{id}"))
                    .font(CODE_LABEL)
                    .color(p.text_faint),
            );
        }

        let mut actions = row().w_full().items_center().gap(6.0);
        if unknown && entry.detached_hold.is_some() {
            let check_id = id.to_owned();
            actions = actions.child(queue_button(
                format!("queue-recheck-{id}"),
                "Check",
                p,
                QueueButtonKind::Secondary,
                move |s: &mut State| s.recheck_detached_hold(&check_id),
            ));
        }
        let recover_id = id.to_owned();
        actions = actions.child(queue_button(
            format!("queue-recover-{id}"),
            "Use text",
            p,
            QueueButtonKind::Secondary,
            move |s: &mut State| s.recover_queued_admission_text(&recover_id),
        ));
        let refresh_id = id.to_owned();
        actions = actions.child(queue_button(
            format!("queue-refresh-{id}"),
            "Refresh",
            p,
            QueueButtonKind::Secondary,
            move |s: &mut State| s.refresh_queue_admission(&refresh_id),
        ));
        if entry.can_replace() {
            let edit_id = id.to_owned();
            actions = actions.child(queue_button(
                format!("queue-edit-{id}"),
                "Edit",
                p,
                QueueButtonKind::Secondary,
                move |s: &mut State| s.begin_queue_edit(&edit_id),
            ));
        }
        let delete_id = id.to_owned();
        actions = actions.child(queue_button(
            format!("queue-delete-{id}"),
            if unknown { "Discard" } else { "Delete" },
            p,
            if unknown {
                QueueButtonKind::Danger
            } else {
                QueueButtonKind::Secondary
            },
            move |s: &mut State| s.delete_queued_admission(&delete_id),
        ));

        panel = panel.child(
            col()
                .key(format!("queue-row-{id}"))
                .role("listitem")
                .w_full()
                .gap(4.0)
                .px(8.0)
                .py(6.0)
                .radius(8.0)
                .fill(p.panel_alt)
                .border(1.0, if unknown { p.warning } else { p.border_soft })
                .child(info)
                .child(actions),
        );
    }

    if let Some(edit) = state.queue_edit.as_ref() {
        let editor = col()
            .key("queue-editor")
            .w_full()
            .gap(6.0)
            .px(8.0)
            .py(7.0)
            .radius(8.0)
            .fill(p.accent_soft)
            .border(1.0, p.accent)
            .child(
                text("Editing queued message — Save moves it to the back of the queue.")
                    .key("queue-edit-banner")
                    .w_full()
                    .wrap()
                    .font(SMALL_STRONG)
                    .color(p.accent),
            )
            .child(
                text_input(&edit.draft, TextStyle::new(13.0, 400.0).lh(19.0))
                    .key("queue-edit-input")
                    .label("Edit queued message")
                    .placeholder("Queued message", p.text_faint)
                    .color(p.text)
                    .selection_color(p.selection)
                    .w_full()
                    .h(38.0)
                    .px(9.0)
                    .py(6.0)
                    .radius(8.0)
                    .fill(p.panel)
                    .border(1.0, p.border_soft)
                    .focus_border(p.accent)
                    .on_edit(|s: &mut State| {
                        &mut s
                            .queue_edit
                            .as_mut()
                            .expect("queue editor input only exists while editing a queued message")
                            .draft
                    }),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(6.0)
                    .child(queue_button(
                        "queue-edit-save".to_owned(),
                        "Save",
                        p,
                        QueueButtonKind::Primary,
                        |s: &mut State| s.save_queue_edit(),
                    ))
                    .child(queue_button(
                        "queue-edit-cancel".to_owned(),
                        "Cancel",
                        p,
                        QueueButtonKind::Secondary,
                        |s: &mut State| s.cancel_queue_edit(),
                    )),
            );
        panel = panel.child(editor);
    }
    Some(panel)
}

fn update_banner(state: &State, p: &Palette) -> Option<El> {
    let version = state.updater.prompt_version()?;
    Some(
        row()
            .key("update-banner")
            .role("status")
            .label(format!("Update {version} is ready to install"))
            .w_full()
            .items_center()
            .gap(10.0)
            .px(12.0)
            .py(8.0)
            .radius(10.0)
            .fill(p.accent_soft)
            .border(1.0, p.accent)
            .child(el().size(8.0, 8.0).radius(4.0).fill(p.accent))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(format!("Update {version} is ready"))
                            .font(SMALL_STRONG)
                            .color(p.text),
                    )
                    .child(
                        text("Downloaded and verified. Restart to apply it.")
                            .font(SMALL)
                            .color(p.text_muted),
                    ),
            )
            .child(button(
                "update-whats-new",
                "What's new",
                p,
                ButtonKind::Secondary,
                true,
                |s| s.open_changelog(),
            ))
            .child(button(
                "update-later",
                "Later",
                p,
                ButtonKind::Secondary,
                true,
                |s| s.dismiss_update_prompt(),
            ))
            .child(button(
                "update-restart",
                "Restart to update",
                p,
                ButtonKind::Primary,
                true,
                |s| s.install_update(),
            )),
    )
}

fn whats_new_banner(state: &State, p: &Palette) -> Option<El> {
    if !state.show_whats_new_banner {
        return None;
    }
    Some(
        row()
            .key("whats-new-banner")
            .role("status")
            .label(format!(
                "Updated to Hermes Rune {}",
                crate::updater::VERSION
            ))
            .w_full()
            .items_center()
            .gap(10.0)
            .px(12.0)
            .py(8.0)
            .radius(10.0)
            .fill(p.panel)
            .border(1.0, p.border)
            .child(
                text(format!("Hermes Rune {}", crate::updater::VERSION))
                    .font(SMALL_STRONG)
                    .color(p.text),
            )
            .child(
                text("See what changed in this release.")
                    .font(SMALL)
                    .color(p.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(button(
                "whats-new-open",
                "What's new",
                p,
                ButtonKind::Primary,
                true,
                |s| s.open_changelog(),
            ))
            .child(button(
                "whats-new-dismiss",
                "Dismiss",
                p,
                ButtonKind::Secondary,
                true,
                |s| s.dismiss_whats_new(),
            )),
    )
}

pub(crate) fn is_ctrl_f(event: &rune::KeyEvent) -> bool {
    if !(event.mods.ctrl || event.mods.cmd) || event.mods.shift || event.mods.alt || event.mods.logo
    {
        return false;
    }
    match &event.key {
        rune::Key::Command('f' | 'F') => true,
        rune::Key::Text(text) => text.eq_ignore_ascii_case("f"),
        _ => false,
    }
}

fn is_ctrl_j(event: &rune::KeyEvent) -> bool {
    if !event.mods.ctrl || event.mods.shift || event.mods.alt || event.mods.logo {
        return false;
    }
    match &event.key {
        rune::Key::Command('j' | 'J') => true,
        rune::Key::Text(text) => text.eq_ignore_ascii_case("j"),
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

fn button(
    key: &str,
    label: &str,
    p: &Palette,
    kind: ButtonKind,
    enabled: bool,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let (fill, hover, fg, border) = if !enabled {
        (p.panel_alt, p.panel_alt, p.text_faint, p.border_soft)
    } else {
        match kind {
            ButtonKind::Primary => (p.accent, p.accent, p.accent_text, p.accent),
            ButtonKind::Secondary => (p.panel, p.hover, p.text, p.border),
            ButtonKind::Danger => (p.danger_bg, p.danger_bg, p.danger, p.danger),
        }
    };
    let mut element = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(enabled)
        .press_on_return()
        .h(40.0)
        .px(14.0)
        .center()
        .radius(10.0)
        .fill(fill)
        .border(1.0, border)
        .child(text(label).font(SMALL_STRONG).color(fg));
    if enabled {
        element = element
            .hover_fill(hover)
            .on_press(move |s: &mut State| on_press(s));
    } else {
        element = element.disabled(true);
    }
    element
}

fn badge(label: &str, p: &Palette) -> El {
    row()
        .px(7.0)
        .py(3.0)
        .radius(6.0)
        .fill(p.accent_soft)
        .border(1.0, p.accent)
        .child(
            text(label)
                .font(TextStyle::new(9.5, 700.0).lh(13.0))
                .color(p.accent),
        )
}

fn unix_now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn relative_time(timestamp: f64) -> String {
    if timestamp <= 0.0 {
        return String::new();
    }
    let now = unix_now_seconds();
    let seconds = (now - timestamp).max(0.0);
    if seconds < 60.0 {
        "now".to_owned()
    } else if seconds < 3_600.0 {
        format!("{}m", (seconds / 60.0) as u64)
    } else if seconds < 86_400.0 {
        format!("{}h", (seconds / 3_600.0) as u64)
    } else if seconds < 86_400.0 * 30.0 {
        format!("{}d", (seconds / 86_400.0) as u64)
    } else if seconds < 86_400.0 * 365.0 {
        format!("{}mo", (seconds / (86_400.0 * 30.0)) as u64)
    } else {
        format!("{}y", (seconds / (86_400.0 * 365.0)) as u64)
    }
}

/// Label for a terminal tab's phase, shown under its screen.
fn terminal_status_label(tab: &crate::terminal_tabs::Tab) -> String {
    use crate::terminal_tabs::{StopReason, TabEnd, TabPhase};
    match tab.phase() {
        TabPhase::Confirm => "Waiting to start".to_owned(),
        TabPhase::Starting => "Starting".to_owned(),
        TabPhase::Open => "Connected".to_owned(),
        TabPhase::Reconnecting { attempt } => format!("Reconnecting (attempt {attempt})"),
        TabPhase::Closing => "Closing".to_owned(),
        TabPhase::Closed(TabEnd::Normal) => "Closed. Close the tab to remove it.".to_owned(),
        TabPhase::Closed(TabEnd::Detached) => {
            "Detached. The gateway keeps the session for a while.".to_owned()
        }
        TabPhase::Closed(TabEnd::ProcessExited) => "The shell exited.".to_owned(),
        TabPhase::TakenOver => "Another view took this terminal".to_owned(),
        TabPhase::NeedsSignIn => "Sign in to the gateway to continue".to_owned(),
        TabPhase::Stopped(StopReason::Forbidden) => "Access denied by the gateway.".to_owned(),
        TabPhase::Stopped(StopReason::Disabled) => {
            "The host terminal is disabled on this gateway.".to_owned()
        }
        TabPhase::Stopped(StopReason::PeerNotAllowed) => {
            "This client may not use the host terminal.".to_owned()
        }
        TabPhase::Stopped(StopReason::CapacityFull) => {
            "The gateway has no free terminal slots.".to_owned()
        }
        TabPhase::Expired => "Session expired".to_owned(),
        TabPhase::Unavailable(_) => "Unavailable: the connection was removed".to_owned(),
        TabPhase::Failed(message) => message.clone(),
    }
}

/// Height of the terminal screen: the visible rows plus the screen's vertical padding. Scrollback
/// scrolls inside this box.
fn terminal_screen_height() -> f32 {
    crate::terminal_panel::OPEN_ROWS as f32 * 17.0 + 12.0
}

/// Foreground colour for a run. Background colours are not drawn in this version.
fn terminal_run_paint(
    attr: &crate::terminal_emulator::Attr,
    p: &Palette,
) -> (Color, Option<Color>) {
    let paint = crate::terminal_panel::run_paint(attr);
    let to_color =
        |(r, g, b): (u8, u8, u8)| rune::hex(&format!("#{r:02x}{g:02x}{b:02x}")).unwrap_or(p.text);
    // Default colours: normal text is drawn on the panel, reversed text is drawn on the text
    // colour, so a reversed cell (the cursor) shows as a block.
    let (default_fg, default_bg) = if paint.reversed {
        (p.panel, Some(p.text))
    } else {
        (p.text, None)
    };
    (
        paint.fg.map(to_color).unwrap_or(default_fg),
        paint.bg.map(to_color).or(default_bg),
    )
}

/// Host terminal tab: the emulator screen as styled rows, a status line and reconnect.
fn right_sidebar_terminal_view(state: &State, id: u64, p: &Palette) -> El {
    use crate::terminal_tabs::TabPhase;
    let Some(tab) = state.terminal.tab(id) else {
        return col().key("terminal-missing").px(10.0).py(8.0).child(
            text("This terminal is no longer open.")
                .font(SMALL)
                .color(p.text_muted),
        );
    };
    if matches!(tab.phase(), TabPhase::Confirm) {
        return terminal_confirm_view(state, id, tab, p);
    }
    let mut screen = col()
        .key(format!("terminal-screen-{id}"))
        .gap(0.0)
        .px(8.0)
        .py(6.0)
        .fill(p.panel)
        .h(terminal_screen_height())
        .scroll(ScrollSpec { stick_bottom: true })
        .focusable(true)
        .label("Terminal screen")
        .on_key(
            move |s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx| {
                let taken = s.terminal_input(id, event);
                if taken {
                    tx.instant();
                }
                taken
            },
        )
        .on_paste_content(
            move |s: &mut State, content: &rune::ClipboardContent, tx: &mut rune::Tx| {
                s.terminal_paste(id, content.text());
                tx.instant();
            },
        )
        .on_wheel(
            move |s: &mut State, event: rune::WheelEvent, tx: &mut rune::Tx| -> bool {
                // A vertical wheel step goes to the program when it asked for mouse reports, and
                // is then not used to scroll the scrollback. Content moving down (dy > 0) means
                // the user scrolled up.
                if event.dy == 0.0 {
                    return false;
                }
                let action = if event.dy > 0.0 {
                    crate::terminal_panel::MouseAction::WheelUp
                } else {
                    crate::terminal_panel::MouseAction::WheelDown
                };
                let taken = s.terminal_mouse(id, action, event.x, event.y);
                if taken {
                    tx.instant();
                }
                taken
            },
        )
        .on_drag(
            move |s: &mut State, drag: &mut rune::Drag, tx: &mut rune::Tx| {
                if drag.touch {
                    return;
                }
                let action = match drag.phase {
                    DragPhase::Down => crate::terminal_panel::MouseAction::Press,
                    DragPhase::Move => crate::terminal_panel::MouseAction::Drag,
                    DragPhase::Up if drag.cancelled => return,
                    DragPhase::Up => crate::terminal_panel::MouseAction::Release,
                };
                if s.terminal_mouse(id, action, drag.x, drag.y) {
                    tx.instant();
                }
            },
        );
    if let Some(emulator) = state.terminal.emulator(id) {
        // Drawn whether or not the tab has focus, but only while the session is live: a failed or
        // stopped tab shows its last screen without a caret.
        let live = matches!(tab.phase(), TabPhase::Open);
        let cursor = (live && emulator.modes().cursor_visible).then(|| emulator.cursor());
        for (y, runs) in crate::terminal_panel::view_rows(emulator, cursor)
            .into_iter()
            .enumerate()
        {
            let mut line = row().key(format!("terminal-row-{id}-{y}")).h(17.0);
            for run in runs {
                let (fg, bg) = terminal_run_paint(&run.attr, p);
                let label = text(run.text).font(CODE).color(fg);
                line = line.child(match bg {
                    Some(bg) => row().fill(bg).child(label),
                    None => label,
                });
            }
            screen = screen.child(line);
        }
    }
    let mut footer = col()
        .key(format!("terminal-status-{id}"))
        .role("status")
        .gap(4.0)
        .px(10.0)
        .py(6.0)
        .child(
            text(terminal_status_label(tab))
                .font(SMALL)
                .color(p.text_muted)
                .wrap(),
        );
    if let Some(notice) = tab.notice() {
        footer = footer.child(
            text(notice.to_owned())
                .font(SMALL)
                .color(p.text_muted)
                .wrap(),
        );
    }
    if matches!(
        tab.phase(),
        TabPhase::Open | TabPhase::Starting | TabPhase::Reconnecting { .. }
    ) {
        footer = footer.child(
            mini_action_button(&format!("terminal-copy-{id}"), "Copy screen", p).on_press(
                move |s: &mut State, tx: &mut rune::Tx| {
                    if let Some(text) = s.terminal.screen_text(id) {
                        tx.copy(&text);
                    }
                },
            ),
        );
        footer = footer.child(
            mini_action_button(&format!("terminal-stop-{id}"), "Stop", p)
                .on_press(move |s: &mut State| s.stop_terminal(id)),
        );
    }
    if matches!(
        tab.phase(),
        TabPhase::TakenOver | TabPhase::NeedsSignIn | TabPhase::Failed(_)
    ) {
        footer = footer.child(
            mini_action_button(&format!("terminal-reconnect-{id}"), "Reconnect", p)
                .on_press(move |s: &mut State| s.reconnect_terminal(id)),
        );
    }
    col().key("terminal-panel").child(screen).child(footer)
}

/// Confirmation step before a host terminal starts: names the host, profile and directory, and
/// sends nothing until the user presses Start.
fn terminal_confirm_view(
    state: &State,
    id: u64,
    tab: &crate::terminal_tabs::Tab,
    p: &Palette,
) -> El {
    let host = state
        .terminal
        .host_label(id)
        .unwrap_or("gateway")
        .to_owned();
    col()
        .key(format!("terminal-confirm-{id}"))
        .gap(6.0)
        .px(10.0)
        .py(8.0)
        .child(
            text("Start a host terminal?")
                .font(BODY_STRONG)
                .color(p.text),
        )
        .child(
            text(format!("Host: {host}"))
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            text(format!("Profile: {}", tab.binding().profile))
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            text("Directory: the gateway's default for this profile")
                .font(SMALL)
                .color(p.text_muted),
        )
        .child(
            row()
                .gap(6.0)
                .child(
                    mini_action_button(&format!("terminal-confirm-start-{id}"), "Start", p)
                        .on_press(move |s: &mut State| s.confirm_terminal(id)),
                )
                .child(
                    mini_action_button(&format!("terminal-confirm-cancel-{id}"), "Cancel", p)
                        .on_press(move |s: &mut State| s.cancel_terminal(id)),
                ),
        )
}
