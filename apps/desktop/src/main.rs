//! Hermes Rune — Phase 0 spike.
//!
//! Run with no flags to attach to the local Hermes gateway (`hermes gateway attach --json`).
//! Use `--demo` to explore fixtures offline, `--url URL --token TOKEN` for a remote gateway, and
//! Rune's usual `--snap/--tree/--script/--scene` flags for headless checks.

#![forbid(unsafe_code)]

mod markdown;
mod state;
mod theme;
#[cfg(test)]
mod ui_tests;
mod view;

use std::path::PathBuf;

use hermes_protocol::Endpoint;
use rune::{App, AppSpec, Key, KeyEvent, Tx};

use crate::state::{Phase, State};

#[derive(Debug, Clone, Default)]
struct Cli {
    url: Option<String>,
    token: Option<String>,
    hermes_bin: Option<PathBuf>,
    demo: bool,
    appearance: Option<bool>,
}

impl Cli {
    fn endpoint(&self) -> Endpoint {
        match &self.url {
            Some(url) => Endpoint::Remote {
                url: url.clone(),
                token: self.token.clone(),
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
            "--hermes-bin" => {
                cli.hermes_bin = Some(PathBuf::from(
                    args.next().ok_or("--hermes-bin needs a value")?,
                ));
            }
            "--demo" => cli.demo = true,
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
    if cli.url.is_none() {
        if let Ok(url) = std::env::var("HERMES_RUNE_URL")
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
    }
    if cli.url.is_none() && cli.token.is_some() {
        return Err("--token / --token-env requires --url (or HERMES_RUNE_URL)".to_owned());
    }
    Ok(cli)
}

fn print_help() {
    println!(
        "hermes-rune {version} — native Rune spike for Hermes Agent\n\n\
         USAGE:\n  hermes-rune [--demo | --url URL [--token TOKEN | --token-env VAR]] [--hermes-bin PATH] [--theme dark|light|system]\n\n\
         By default the client runs `hermes gateway attach --json` and attaches to the current\n\
         local host gateway. It never installs or starts the Hermes runtime.\n\n\
         REMOTE:\n  --url URL alone probes the gateway first: open gateways connect directly, and a\n  username/password gateway shows a sign-in card. Pass --token / --token-env only for a\n  remote configured with a deployment session token.\n\n\
         ENVIRONMENT:\n  HERMES_RUNE_URL, HERMES_RUNE_TOKEN, HERMES_BIN\n\n\
         RUNE HEADLESS FLAGS:\n  --scene demo|light|approval|streaming|empty|signin|disconnected\n  --snap out.png --size 1240x800 --tree out.json --script events.json\n\n\
         Remote tokens passed on the command line are visible in the process list; prefer\n\
         --token-env or HERMES_RUNE_TOKEN.",
        version = env!("CARGO_PKG_VERSION")
    );
}

fn on_key(state: &mut State, event: &KeyEvent, _tx: &mut Tx) -> bool {
    match event.key {
        Key::Command('n') => {
            if !state.busy {
                state.new_chat();
                return true;
            }
            false
        }
        Key::Command('r') if state.phase == Phase::Disconnected && !state.demo => {
            state.start_connect();
            true
        }
        _ => false,
    }
}

fn main() {
    let cli = parse_cli().unwrap_or_else(|error| {
        eprintln!("hermes-rune: {error}\nTry --help.");
        std::process::exit(2);
    });

    let mut spec = AppSpec::<State> {
        scenes: &[
            ("demo", |s| *s = State::demo_scene("demo")),
            ("light", |s| *s = State::demo_scene("light")),
            ("approval", |s| *s = State::demo_scene("approval")),
            ("streaming", |s| *s = State::demo_scene("streaming")),
            ("empty", |s| *s = State::demo_scene("empty")),
            ("signin", |s| *s = State::demo_scene("signin")),
            ("disconnected", |s| *s = State::demo_scene("disconnected")),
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

    let app = App::new(spec);
    let handle = app.handle();
    let init_handle = handle.clone();
    let init_cli = cli.clone();
    app.init(move || init_cli.state(Some(init_handle)))
        .on_ready(move |_| {
            handle.update(|state, tx| {
                state.begin();
                tx.instant();
            });
        })
        .run();
}
