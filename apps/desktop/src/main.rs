//! Hermes Rune — Phase 0 spike.
//!
//! Run with no flags to attach to the local Hermes gateway (`hermes gateway attach --json`).
//! Use `--demo` to explore fixtures offline, `--url URL --token TOKEN` for a remote gateway, and
//! Rune's usual `--snap/--tree/--script/--scene` flags for headless checks.

#![forbid(unsafe_code)]

mod agent_avatar;
mod agent_config;
mod agent_reads;
mod backup;
mod branding;
mod changelog;
mod device_execution;
mod diff;
mod group_content;
mod group_send;
mod history_ghost;
mod html_preview;
mod keybindings;
mod keycaps;
mod markdown;
mod media;
mod notifications;
mod palette;
mod preferences;
mod session_source;
mod session_tabs;
mod state;
mod terminal_emulator;
mod terminal_panel;
mod terminal_store;
mod terminal_tabs;
mod theme;
mod tool_content;
mod tray;
#[cfg(test)]
mod ui_tests;
mod updater;
mod view;

use std::collections::BTreeMap;
use std::path::PathBuf;

use hermes_protocol::{Endpoint, HermesLaunchTarget, normalize_remote_headers};
use rune::{App, AppSpec, Key, KeyEvent, Tx};

use crate::state::{Phase, State};

#[derive(Debug, Clone, Default)]
struct Cli {
    url: Option<String>,
    token: Option<String>,
    headers: BTreeMap<String, String>,
    header_args: Vec<(String, String)>,
    hermes_bin: Option<PathBuf>,
    demo: bool,
    /// Force the local `hermes gateway attach` path even when Hermes Desktop selects a remote.
    local: bool,
    appearance: Option<bool>,
}

impl Cli {
    fn endpoint(&self) -> Endpoint {
        match &self.url {
            Some(url) => Endpoint::Remote {
                url: url.clone(),
                token: self.token.clone(),
                headers: self.headers.clone(),
            },
            None => Endpoint::LocalAttach {
                hermes_bin: self.hermes_bin.clone(),
            },
        }
    }

    fn state(&self, handle: Option<rune::AppHandle<State>>) -> State {
        let mut state = if self.demo {
            State::demo_scene("demo")
        } else {
            State::new(self.endpoint(), handle)
        };
        if !self.demo {
            state.load_preferences();
        }
        if let Some(appearance) = self.appearance {
            state.appearance = Some(appearance);
        }
        state
    }
}

fn parse_cli() -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => {
                cli.url = Some(args.next().ok_or("--url needs a value")?);
            }
            "--token" => {
                cli.token = Some(args.next().ok_or("--token needs a value")?);
            }
            "--token-env" => {
                let name = args.next().ok_or("--token-env needs a variable name")?;
                let value = std::env::var(&name)
                    .map_err(|_| format!("environment variable {name} is not set"))?;
                cli.token = Some(value);
            }
            "--header" => {
                let raw = args.next().ok_or("--header needs `Name: value`")?;
                let (name, value) = raw
                    .split_once(':')
                    .or_else(|| raw.split_once('='))
                    .ok_or("--header expects `Name: value`")?;
                cli.header_args
                    .push((name.trim().to_owned(), value.trim().to_owned()));
            }
            "--hermes-bin" => {
                cli.hermes_bin = Some(PathBuf::from(
                    args.next().ok_or("--hermes-bin needs a value")?,
                ));
            }
            "--demo" => cli.demo = true,
            "--local" => cli.local = true,
            "--theme" => match args.next().as_deref() {
                Some("dark") => cli.appearance = Some(true),
                Some("light") => cli.appearance = Some(false),
                Some("system") => cli.appearance = None,
                other => {
                    return Err(format!(
                        "--theme expects dark, light or system (got {other:?})"
                    ));
                }
            },
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            // Rune's own tooling flags (--snap, --scene, --size, --list-scenes, ...) are left for
            // the framework parser. Values of unknown flags are simply skipped here.
            _ => {}
        }
    }
    if cli.url.is_none()
        && let Ok(url) = std::env::var("HERMES_RUNE_URL")
        && !url.trim().is_empty()
    {
        cli.url = Some(url);
    }
    if cli.token.is_none()
        && let Ok(token) = std::env::var("HERMES_RUNE_TOKEN")
        && !token.trim().is_empty()
    {
        cli.token = Some(token);
    }
    // No explicit destination: follow the connection Hermes Desktop itself would open on launch
    // (`primary`, or `lastUsed` when launchMode is `last-used`). If its registry is missing or
    // selects the local device, fall through to the local `hermes gateway attach` path.
    if cli.url.is_none() && !cli.local && !cli.demo {
        match hermes_protocol::load_hermes_launch_target() {
            Some(HermesLaunchTarget::Remote {
                url,
                token,
                headers,
                ..
            }) => {
                cli.url = Some(url);
                if cli.token.is_none() {
                    cli.token = token;
                }
                cli.headers = headers;
            }
            Some(HermesLaunchTarget::Local) | None => {}
            Some(HermesLaunchTarget::Unsupported { kind, label }) => {
                let label = label
                    .filter(|label| !label.trim().is_empty())
                    .map(|label| format!(" ({label})"))
                    .unwrap_or_default();
                return Err(format!(
                    "Hermes Desktop's selected connection{label} is a `{kind}` connection, which hermes-rune cannot dial yet. Pass --url URL for a remote gateway or --local for the local gateway."
                ));
            }
        }
    }
    if cli.url.is_none() && cli.token.is_some() {
        return Err(
            "A token was provided but no remote URL was selected; pass --url or set HERMES_RUNE_URL."
                .to_owned(),
        );
    }
    if !cli.header_args.is_empty() && cli.url.is_none() {
        return Err("--header requires a remote gateway URL.".to_owned());
    }
    for (name, value) in cli.header_args.drain(..) {
        if let Some(existing) = cli
            .headers
            .keys()
            .find(|key| key.eq_ignore_ascii_case(&name))
            .cloned()
        {
            cli.headers.remove(&existing);
        }
        cli.headers.insert(name, value);
    }
    cli.headers = normalize_remote_headers(cli.headers)
        .map_err(|error| format!("invalid --header: {error}"))?;
    Ok(cli)
}

fn print_help() {
    println!(
        "hermes-rune {version} — native Rune desktop client for Hermes Agent\n\n\
         USAGE:\n  hermes-rune [--demo | [--url URL [--token TOKEN | --token-env VAR] [--header 'Name: value']... | --local]] [--hermes-bin PATH] [--theme dark|light|system]\n\n\
         CONNECTION:\n  With no destination flag, the client follows Hermes Desktop's saved selection in\n  $HERMES_HOME/gateway-connections.json (normally ~/.hermes): the remote gateway named by\n  that registry is used directly, and a local selection falls back to running\n  `hermes gateway attach --json` against the local gateway. --url overrides the registry;\n  --local forces the local attach path. It never installs or starts the Hermes runtime.\n\n\
         REMOTE:\n  --url URL alone probes the gateway first: open gateways connect directly, a readable\n  Hermes Desktop cookie session is reused when present, and otherwise a username/password\n  gateway shows a sign-in card. Pass --token / --token-env only for a remote configured\n  with a deployment session token.\n\n\
         ENVIRONMENT:\n  HERMES_RUNE_URL, HERMES_RUNE_TOKEN, HERMES_BIN, HERMES_HOME\n\n\
         UPDATES:\n  --version                Print version and release channel\n  --install-linux          Install this binary into the user prefix\n  --uninstall-linux        Remove the user install (keeps preferences and data)\n\n\
         RUNE HEADLESS FLAGS:\n  --scene demo|light|approval|streaming|empty|signin|disconnected|settings\n  --snap out.png --size 1240x800 --tree out.json --script events.json\n\n\
         Remote tokens passed on the command line are visible in the process list; prefer\n\
         --token-env or HERMES_RUNE_TOKEN.",
        version = env!("CARGO_PKG_VERSION")
    );
}

fn on_key(state: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if state.keybinding_editing.is_some() {
        if matches!(&event.key, Key::Escape) {
            state.cancel_keybinding_edit();
        } else {
            state.capture_keybinding_event(event);
        }
        tx.instant();
        return true;
    }
    if state.command_palette_open {
        match &event.key {
            Key::Escape => {
                state.close_command_palette();
                tx.instant();
                return true;
            }
            Key::Up => {
                state.move_command_palette_selection(-1);
                tx.instant();
                return true;
            }
            Key::Down => {
                state.move_command_palette_selection(1);
                tx.instant();
                return true;
            }
            Key::Tab => {
                state.move_command_palette_selection(if event.mods.shift { -1 } else { 1 });
                tx.instant();
                return true;
            }
            Key::Home => {
                state.command_palette_select_first();
                tx.instant();
                return true;
            }
            Key::End => {
                state.command_palette_select_last();
                tx.instant();
                return true;
            }
            Key::Enter => {
                let effect = state.activate_command_palette_selected();
                crate::view::apply_palette_effect(state, effect, tx);
                tx.instant();
                return true;
            }
            _ => {}
        }
    }
    if let Some(action) = state.keybinding_action_for_event(event) {
        match action {
            crate::keybindings::KeybindingAction::TranscriptSearch => {
                state.open_transcript_search();
                tx.focus("transcript-search-input", true);
                tx.instant();
                return true;
            }
            crate::keybindings::KeybindingAction::ZoomIn => {
                state.zoom_in();
                tx.instant();
                return true;
            }
            crate::keybindings::KeybindingAction::ZoomOut => {
                state.zoom_out();
                tx.instant();
                return true;
            }
            crate::keybindings::KeybindingAction::ZoomReset => {
                state.reset_zoom();
                tx.instant();
                return true;
            }
            crate::keybindings::KeybindingAction::NewChat => {
                if !state.busy {
                    state.new_chat();
                    return true;
                }
                return false;
            }
            crate::keybindings::KeybindingAction::Reconnect => {
                if state.phase == Phase::Disconnected && !state.demo {
                    state.start_connect();
                    return true;
                }
                return false;
            }
            crate::keybindings::KeybindingAction::CommandPalette => {
                if state.command_palette_open {
                    state.close_command_palette();
                    tx.instant();
                    return true;
                }
                if state.open_command_palette() {
                    tx.focus("palette-search", true);
                    tx.instant();
                    return true;
                }
                return false;
            }
        }
    }
    if matches!(&event.key, Key::Escape) && state.dismiss_confirmations() {
        tx.instant();
        return true;
    }
    false
}

fn on_window_focus(state: &mut State, focused: bool, tx: &mut Tx) {
    state.set_window_focused(focused);
    tx.instant();
}

fn main() {
    updater::run_cli_if_asked();

    let cli = parse_cli().unwrap_or_else(|error| {
        eprintln!("hermes-rune: {error}\nTry --help.");
        std::process::exit(2);
    });
    branding::install_window_icon();
    let _ = rune_notify::register(
        &rune_notify::Identity::new("hermes-rune", "Hermes Rune").icon_name("hermes-rune"),
    );
    rune_notify::prepare();

    let mut spec = AppSpec::<State> {
        setup: Some(|state: &mut State, waker: rune::Waker| state.attach_media_waker(waker)),
        scenes: &[
            ("demo", |s| *s = State::demo_scene("demo")),
            ("light", |s| *s = State::demo_scene("light")),
            ("approval", |s| *s = State::demo_scene("approval")),
            ("models", |s| *s = State::demo_scene("models")),
            ("model-options", |s| *s = State::demo_scene("model-options")),
            ("settings", |s| *s = State::demo_scene("settings")),
            ("session-menu", |s| *s = State::demo_scene("session-menu")),
            ("operations-starmap", |s| {
                *s = State::demo_scene("operations-starmap")
            }),
            ("operations-inbox", |s| {
                *s = State::demo_scene("operations-inbox")
            }),
            ("project-selector-loading", |s| {
                *s = State::demo_scene("project-selector-loading")
            }),
            ("terminal-confirm", |s| {
                *s = State::demo_scene("terminal-confirm")
            }),
            ("terminal-open", |s| *s = State::demo_scene("terminal-open")),
            ("device-consent", |s| {
                *s = State::demo_scene("device-consent")
            }),
            ("terminal-unavailable", |s| {
                *s = State::demo_scene("terminal-unavailable")
            }),
            ("terminal-stopped", |s| {
                *s = State::demo_scene("terminal-stopped")
            }),
            ("terminal-ended", |s| {
                *s = State::demo_scene("terminal-ended")
            }),
            ("profiles", |s| *s = State::demo_scene("profiles")),
            ("agents", |s| *s = State::demo_scene("agents")),
            ("agent-instructions", |s| {
                *s = State::demo_scene("agent-instructions")
            }),
            ("agent-model", |s| *s = State::demo_scene("agent-model")),
            ("agent-create", |s| *s = State::demo_scene("agent-create")),
            ("agent-chat", |s| *s = State::demo_scene("agent-chat")),
            ("agent-memory", |s| *s = State::demo_scene("agent-memory")),
            ("agent-workspace", |s| {
                *s = State::demo_scene("agent-workspace")
            }),
            ("agent-limits", |s| *s = State::demo_scene("agent-limits")),
            ("agent-safety", |s| *s = State::demo_scene("agent-safety")),
            ("agent-skills", |s| *s = State::demo_scene("agent-skills")),
            ("agent-toolsets", |s| {
                *s = State::demo_scene("agent-toolsets")
            }),
            ("agent-mcp", |s| *s = State::demo_scene("agent-mcp")),
            ("attachments", |s| *s = State::demo_scene("attachments")),
            ("media", |s| *s = State::demo_scene("media")),
            ("artifacts", |s| *s = State::demo_scene("artifacts")),
            ("streaming", |s| *s = State::demo_scene("streaming")),
            ("empty", |s| *s = State::demo_scene("empty")),
            ("autopredict-history", |s| {
                *s = State::demo_scene("autopredict-history")
            }),
            ("autopredict-suggestion", |s| {
                *s = State::demo_scene("autopredict-suggestion")
            }),
            ("connecting", |s| *s = State::demo_scene("connecting")),
            ("signin", |s| *s = State::demo_scene("signin")),
            ("signin-oauth", |s| *s = State::demo_scene("signin-oauth")),
            ("disconnected", |s| *s = State::demo_scene("disconnected")),
            ("palette", |s| *s = State::demo_scene("palette")),
            ("palette-light", |s| *s = State::demo_scene("palette-light")),
            ("files", |s| *s = State::demo_scene("files")),
            ("file-preview", |s| *s = State::demo_scene("file-preview")),
            ("operations-usage-billing", |s| {
                *s = State::demo_scene("operations-usage-billing")
            }),
            ("clarify", |s| *s = State::demo_scene("clarify")),
            ("settings-billing", |s| {
                *s = State::demo_scene("settings-billing")
            }),
            ("operations-logs", |s| {
                *s = State::demo_scene("operations-logs")
            }),
            ("operations-messaging", |s| {
                *s = State::demo_scene("operations-messaging")
            }),
            ("rollback-diff", |s| *s = State::demo_scene("rollback-diff")),
            ("screenshot", |s| *s = State::demo_scene("screenshot")),
            ("groups-capabilities", |s| {
                *s = State::demo_scene("groups-capabilities")
            }),
            ("groups-sidebar", |s| {
                *s = State::demo_scene("groups-sidebar")
            }),
            ("group-room-settings", |s| {
                *s = State::demo_scene("group-room-settings")
            }),
            ("groups-sidebar-empty", |s| {
                *s = State::demo_scene("groups-sidebar-empty")
            }),
            ("groups-sidebar-error", |s| {
                *s = State::demo_scene("groups-sidebar-error")
            }),
            ("groups-create", |s| *s = State::demo_scene("groups-create")),
            ("group-room", |s| *s = State::demo_scene("group-room")),
            ("group-room-light", |s| {
                *s = State::demo_scene("group-room-light")
            }),
            ("group-room-empty", |s| {
                *s = State::demo_scene("group-room-empty")
            }),
            ("group-room-error", |s| {
                *s = State::demo_scene("group-room-error")
            }),
            ("group-room-loading", |s| {
                *s = State::demo_scene("group-room-loading")
            }),
            ("group-room-pending", |s| {
                *s = State::demo_scene("group-room-pending")
            }),
            ("group-room-safety", |s| {
                *s = State::demo_scene("group-room-safety")
            }),
        ],
        on_key: Some(on_key),
        ..AppSpec::new(
            "Hermes Rune",
            (1240.0, 800.0),
            || unreachable!("init is supplied below"),
            view::view,
        )
    };
    spec.min_size = Some((920.0, 600.0));

    // Quit detaches every live terminal socket first, so the gateway keeps those sessions (HER-313).
    let app = App::new(spec)
        .keep_running()
        .on_focus(on_window_focus)
        .on_quit_cleanup(
            std::time::Duration::from_secs(2),
            |s: &mut State, cleanup, _tx| {
                s.terminal_shutdown();
                cleanup.finish();
            },
        );
    let handle = app.handle();
    let init_handle = handle.clone();
    let init_cli = cli.clone();
    let tray_holder = tray::tray_holder();
    let ready_tray = tray_holder.clone();
    let ready_handle = handle.clone();
    let ready_click_handle = handle.clone();
    let ready_permission_handle = handle.clone();
    app.init(move || init_cli.state(Some(init_handle)))
        .on_ready(move |_| {
            tray::install_once(&ready_tray, ready_handle.clone());
            let permission_handle = ready_permission_handle.clone();
            rune_notify::permission(move |permission| {
                let handle = permission_handle.clone();
                handle.update(move |state, tx| {
                    state.set_notification_permission(permission);
                    tx.instant();
                });
            });
            let change_handle = ready_permission_handle.clone();
            rune_notify::on_permission_change(move |permission| {
                let handle = change_handle.clone();
                handle.update(move |state, tx| {
                    state.set_notification_permission(permission);
                    tx.instant();
                });
            });
            let click_handle = ready_click_handle.clone();
            rune_notify::on_click(move |click| {
                let activation_token = click.activation_token().map(str::to_owned);
                let payload = notifications::NotificationClick {
                    id: click.id.clone(),
                    info: click.info.clone(),
                };
                let ui_handle = click_handle.clone();
                if let Some(token) = activation_token {
                    click_handle.activate(token);
                } else {
                    click_handle.open();
                }
                ui_handle.update(move |state, tx| {
                    state.handle_notification_click(payload);
                    tx.instant();
                });
            });
            handle.update(|state, tx| {
                state.start_updater();
                state.begin();
                tx.instant();
            });
        })
        .run();
    drop(tray_holder);
}
