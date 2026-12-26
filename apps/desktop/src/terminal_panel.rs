//! Host terminal panel runtime: the pure tab controller plus one live session and emulator per
//! tab, and the executor that turns controller effects into session calls.
//!
//! Threads: session calls run on the UI thread and never block (they only queue commands). Each
//! session's events are pumped by a small thread that hands them to `AppHandle::update`. The
//! ticket dial and the one-shot close run on background threads. Without an app handle (tests,
//! demo) effects are applied inline and no network work starts.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use hermes_protocol::{
    ConnectionRoute, HostTerminalOptions, HostTerminalSession, HostTerminalSessionError,
    TerminalClose, TerminalEvent, TerminalState, close_host_terminal,
};
use rune::{AppHandle, Key, KeyEvent, Tx};

use crate::state::State;
use crate::terminal_emulator::{Attr, Cell, Color as TermColor, Emulator};
use crate::terminal_tabs::{Tab, TabEffect, TabError, TerminalBinding, TerminalTabs};

/// Size used when a terminal opens. Resizing from the view is not wired yet.
pub const OPEN_COLS: u16 = 80;
pub const OPEN_ROWS: u16 = 24;

/// Approximate advance of one monospace cell at the terminal font size, and the horizontal
/// padding the screen adds. Columns follow the sidebar width with these numbers; the height is
/// not tracked yet, so rows stay at `OPEN_ROWS`.
const CELL_WIDTH_PX: f32 = 7.5;
const SCREEN_PADDING_PX: f32 = 16.0;
/// Inset of the screen's first cell from its top-left corner (the screen's own padding).
pub const SCREEN_INSET_X: f32 = 8.0;
pub const SCREEN_INSET_Y: f32 = 6.0;
/// Height of one rendered screen row.
pub const ROW_HEIGHT_PX: f32 = 17.0;

/// A pointer action on the terminal screen, as the program sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    /// Left button pressed.
    Press,
    /// Left button released.
    Release,
    /// Left button moved while held.
    Drag,
    WheelUp,
    WheelDown,
}

/// The 1-based cell under a point in the screen's own coordinates, clamped to the screen.
pub fn cell_at(x: f32, y: f32, cols: usize, rows: usize) -> (usize, usize) {
    let col = ((x - SCREEN_INSET_X) / CELL_WIDTH_PX).floor().max(0.0) as usize + 1;
    let row = ((y - SCREEN_INSET_Y) / ROW_HEIGHT_PX).floor().max(0.0) as usize + 1;
    (col.min(cols.max(1)), row.min(rows.max(1)))
}

/// SGR (DECSET 1006) mouse report: `ESC [ < code ; col ; row M` (or `m` for a release).
pub fn sgr_mouse_report(action: MouseAction, col: usize, row: usize) -> Vec<u8> {
    let (code, end) = match action {
        MouseAction::Press => (0, 'M'),
        MouseAction::Release => (0, 'm'),
        MouseAction::Drag => (32, 'M'),
        MouseAction::WheelUp => (64, 'M'),
        MouseAction::WheelDown => (65, 'M'),
    };
    format!("\x1b[<{code};{col};{row}{end}").into_bytes()
}

/// X10 mouse report: `ESC [ M` then the code, column and row, each offset by 32. Columns and rows
/// past 223 cannot be encoded and are clamped.
pub fn x10_mouse_report(action: MouseAction, col: usize, row: usize) -> Vec<u8> {
    let code = match action {
        MouseAction::Press => 0,
        MouseAction::Release => 3,
        MouseAction::Drag => 32,
        MouseAction::WheelUp => 64,
        MouseAction::WheelDown => 65,
    };
    vec![
        0x1b,
        b'[',
        b'M',
        code + 32,
        (col.min(223) + 32) as u8,
        (row.min(223) + 32) as u8,
    ]
}

/// Columns that fit a sidebar of `width` points, kept within a usable range.
pub fn cols_for_width(width: f32) -> u16 {
    if !width.is_finite() {
        return OPEN_COLS;
    }
    ((width - SCREEN_PADDING_PX) / CELL_WIDTH_PX)
        .floor()
        .clamp(20.0, 400.0) as u16
}

/// What the confirmation card names as the host: the gateway URL without its query or
/// credentials, or a fixed label for the modes that have no URL.
pub fn host_label(endpoint: &hermes_protocol::Endpoint) -> String {
    use hermes_protocol::Endpoint;
    match endpoint {
        Endpoint::LocalAttach { .. } => "local gateway (attach)".to_owned(),
        Endpoint::Remote { url, .. } => hermes_protocol::redact_url(url),
        Endpoint::RemoteSignIn { .. } => "remote gateway (signed in)".to_owned(),
    }
}

struct Runtime {
    host: String,
    route: Option<ConnectionRoute>,
    session: Option<HostTerminalSession>,
    emulator: Emulator,
    /// Saved output from before a relaunch. Shown before a fresh shell's replay; dropped when the
    /// gateway reattaches the old shell, since the server replays that shell's own history.
    pending_revive: Option<String>,
}

/// Every host terminal tab with its live runtime.
#[derive(Default)]
pub struct TerminalPanel {
    tabs: TerminalTabs,
    runtimes: BTreeMap<u64, Runtime>,
}

impl TerminalPanel {
    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.tab(id)
    }

    pub fn emulator(&self, id: u64) -> Option<&Emulator> {
        self.runtimes.get(&id).map(|runtime| &runtime.emulator)
    }

    /// Creates a tab bound to `binding` and its connection. No network until [`Self::confirm`].
    pub fn open(
        &mut self,
        route: Option<ConnectionRoute>,
        binding: TerminalBinding,
        cwd: Option<String>,
    ) -> u64 {
        let id = self.tabs.open(binding, OPEN_COLS, OPEN_ROWS, cwd);
        self.runtimes.insert(
            id,
            Runtime {
                host: String::new(),
                route,
                session: None,
                emulator: Emulator::new(usize::from(OPEN_COLS), usize::from(OPEN_ROWS)),
                pending_revive: None,
            },
        );
        id
    }

    /// Restores a saved tab (relaunch): dials again with the saved terminal id. `revive` is the
    /// saved output, shown if the gateway starts a fresh shell instead of reattaching.
    pub fn restore(
        &mut self,
        route: Option<ConnectionRoute>,
        binding: TerminalBinding,
        terminal_id: String,
        revive: String,
        handle: Option<&AppHandle<State>>,
    ) -> u64 {
        let (id, effects) = self
            .tabs
            .restore(binding, OPEN_COLS, OPEN_ROWS, terminal_id);
        self.runtimes.insert(
            id,
            Runtime {
                host: String::new(),
                route,
                session: None,
                emulator: Emulator::new(usize::from(OPEN_COLS), usize::from(OPEN_ROWS)),
                pending_revive: (!revive.is_empty()).then_some(revive),
            },
        );
        self.apply(effects, handle);
        id
    }

    /// The lines `terminal.read` returns for tab `id`. Line indices run over scrollback then the
    /// screen; the default window is the visible screen.
    pub fn read(
        &self,
        id: u64,
        start: Option<usize>,
        count: Option<usize>,
    ) -> Option<crate::agent_reads::TerminalRead> {
        let runtime = self.runtimes.get(&id)?;
        let emulator = &runtime.emulator;
        let lines = history_lines(emulator);
        let (_, rows) = emulator.size();
        let screen_top = lines.len().saturating_sub(rows);
        let window = crate::agent_reads::window(lines.len(), start, count, screen_top, rows);
        let text = crate::agent_reads::terminal_text(&lines[window.from..window.to]);
        Some(crate::agent_reads::TerminalRead {
            total_lines: window.total,
            start: window.from,
            end: window.to,
            viewport_rows: rows,
            cursor_row: screen_top + emulator.cursor().1,
            text,
        })
    }

    /// The tabs to save: every tab that holds a gateway terminal id and has not ended, with the
    /// tail of its output. A tab that is still waiting for its saved output keeps that text.
    pub fn snapshot(&self) -> Vec<crate::terminal_store::StoredTab> {
        self.tabs
            .tabs()
            .iter()
            .filter(|tab| tab.is_live_for_save())
            .filter_map(|tab| {
                let terminal_id = tab.saved_terminal_id()?.to_owned();
                let runtime = self.runtimes.get(&tab.id())?;
                let revive_text = match &runtime.pending_revive {
                    Some(text) => text.clone(),
                    None => crate::terminal_store::revive_text(&history_lines(&runtime.emulator)),
                };
                Some(crate::terminal_store::StoredTab {
                    connection: tab.binding().connection.clone(),
                    profile: tab.binding().profile.clone(),
                    terminal_id,
                    revive_text,
                })
            })
            .collect()
    }

    /// Host name shown on the confirmation card for tab `id`.
    pub fn set_host_label(&mut self, id: u64, label: String) {
        if let Some(runtime) = self.runtimes.get_mut(&id) {
            runtime.host = label;
        }
    }

    pub fn host_label(&self, id: u64) -> Option<&str> {
        self.runtimes.get(&id).map(|runtime| runtime.host.as_str())
    }

    /// New size for tab `id`. The emulator follows at once; the socket follows when it is open,
    /// and a tab that has not started yet dials with the new size.
    pub fn resize(
        &mut self,
        id: u64,
        cols: u16,
        rows: u16,
        handle: Option<&AppHandle<State>>,
    ) -> Result<(), TabError> {
        let effects = self.tabs.resize(id, cols, rows)?;
        if let Some(runtime) = self.runtimes.get_mut(&id) {
            runtime
                .emulator
                .resize(usize::from(cols), usize::from(rows));
        }
        self.apply(effects, handle);
        Ok(())
    }

    /// Headless scenes only: starts a tab without a dial so fixture events can be fed.
    pub fn fixture_start(&mut self, id: u64) -> Result<(), TabError> {
        self.tabs.fixture_start(id)
    }

    /// The user confirmed the start: dial a new session.
    pub fn confirm(&mut self, id: u64, handle: Option<&AppHandle<State>>) -> Result<(), TabError> {
        let effects = self.tabs.confirm(id)?;
        self.apply(effects, handle);
        Ok(())
    }

    /// The user closes the tab on the server.
    pub fn close(&mut self, id: u64, handle: Option<&AppHandle<State>>) -> Result<(), TabError> {
        let effects = self.tabs.close(id)?;
        self.apply(effects, handle);
        Ok(())
    }

    /// The user explicitly reattaches or retries after a stop that needs them.
    pub fn reattach(&mut self, id: u64, handle: Option<&AppHandle<State>>) -> Result<(), TabError> {
        let effects = self.tabs.reconnect_now(id)?;
        self.apply(effects, handle);
        Ok(())
    }

    /// Socket event for `generation`, from the pump or a test.
    pub fn event(
        &mut self,
        id: u64,
        generation: u64,
        event: TerminalEvent,
        handle: Option<&AppHandle<State>>,
    ) {
        let current = self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.generation() == generation);
        if current
            && matches!(event, TerminalEvent::State(TerminalState::Open))
            && let Some(runtime) = self.runtimes.get_mut(&id)
        {
            // Replay is over: queries from the terminal's own program may be answered again.
            runtime.emulator.set_replies_enabled(true);
        }
        let effects = self.tabs.event(id, generation, event);
        self.apply(effects, handle);
    }

    /// Reconnect timer fired for `generation`.
    pub fn reconnect_due(&mut self, id: u64, generation: u64, handle: Option<&AppHandle<State>>) {
        let effects = self.tabs.reconnect_due(id, generation);
        self.apply(effects, handle);
    }

    /// Sends keyboard bytes to tab `id` while it is open. The screen element that owns the tab
    /// is the only caller, and Rune delivers keys to that element only while it has focus.
    /// Returns false when the tab cannot take input.
    pub fn input(&mut self, id: u64, bytes: Vec<u8>, handle: Option<&AppHandle<State>>) -> bool {
        let open = self
            .tabs
            .tab(id)
            .is_some_and(|tab| tab.phase() == &crate::terminal_tabs::TabPhase::Open);
        if !open {
            return false;
        }
        if let Ok(effect) = self.tabs.write(id, bytes) {
            self.apply(vec![effect], handle);
        }
        true
    }

    /// Text to paste into tab `id`, framed for the program's mode. Bracketed paste (DECSET 2004)
    /// wraps the text in markers and removes any end marker inside it, so pasted text cannot end
    /// the paste early. Without it, newlines become carriage returns, as a keyboard sends them.
    pub fn paste_bytes(&self, id: u64, text: &str) -> Option<Vec<u8>> {
        let bracketed = self
            .runtimes
            .get(&id)
            .is_some_and(|runtime| runtime.emulator.modes().bracketed_paste);
        Some(paste_frame(text, bracketed))
    }

    /// Plain text of the visible screen, for the Copy button.
    pub fn screen_text(&self, id: u64) -> Option<String> {
        self.runtimes
            .get(&id)
            .map(|runtime| runtime.emulator.plain_text())
    }

    /// Bytes to send for a pointer action at screen point (x, y), or None when the program has not
    /// asked for that report (the app then handles the action itself, such as scrolling).
    pub fn mouse_bytes(&self, id: u64, action: MouseAction, x: f32, y: f32) -> Option<Vec<u8>> {
        let runtime = self.runtimes.get(&id)?;
        let modes = runtime.emulator.modes();
        if !modes.mouse_requested || (action == MouseAction::Drag && !modes.mouse_drag) {
            return None;
        }
        let (cols, rows) = runtime.emulator.size();
        let (col, row) = cell_at(x, y, cols, rows);
        Some(if modes.mouse_sgr {
            sgr_mouse_report(action, col, row)
        } else {
            x10_mouse_report(action, col, row)
        })
    }

    /// Drops a tab that can no longer continue. Returns false for live tabs.
    pub fn remove(&mut self, id: u64) -> bool {
        if !self.tabs.remove_final(id) {
            return false;
        }
        self.runtimes.remove(&id);
        true
    }

    /// The connection `key` was removed: its tabs stop and detach. Other tabs are untouched.
    /// Not called yet: the app has no connection-removal hook (see HER-304 notes).
    pub fn connection_removed(&mut self, key: &str, handle: Option<&AppHandle<State>>) {
        let effects = self.tabs.connection_removed(key);
        self.apply(effects, handle);
    }

    /// The app is exiting: detach every live socket, so the gateway keeps each session for a later
    /// attach instead of seeing a dropped connection. Called from the app's quit cleanup.
    pub fn shutdown(&mut self) {
        let effects = self.tabs.shutdown();
        self.apply(effects, None);
        self.runtimes.clear();
    }

    fn send(
        &self,
        tab: u64,
        action: impl FnOnce(&HostTerminalSession) -> Result<(), HostTerminalSessionError>,
    ) -> Result<(), HostTerminalSessionError> {
        match self
            .runtimes
            .get(&tab)
            .and_then(|runtime| runtime.session.as_ref())
        {
            Some(session) => action(session),
            None => Err(HostTerminalSessionError::Ended),
        }
    }

    /// Runs controller effects. Results that come back synchronously (for example a refused
    /// dial) are applied in the same pass.
    fn apply(&mut self, effects: Vec<TabEffect>, handle: Option<&AppHandle<State>>) {
        let mut queue: VecDeque<TabEffect> = effects.into();
        while let Some(effect) = queue.pop_front() {
            match effect {
                TabEffect::Dial {
                    tab,
                    generation,
                    options,
                } => {
                    let Some(runtime) = self.runtimes.get_mut(&tab) else {
                        continue;
                    };
                    // Replacing the session drops the previous socket (a detach).
                    runtime.session = None;
                    let Some(route) = runtime.route.clone() else {
                        // The connection is gone from the registry: the start fails visibly.
                        queue.extend(self.tabs.event(
                            tab,
                            generation,
                            TerminalEvent::Error(HostTerminalSessionError::Dial(
                                "the connection is not available".to_owned(),
                            )),
                        ));
                        continue;
                    };
                    match HostTerminalSession::start(options, move |opts| {
                        route.host_terminal_dial(opts)
                    }) {
                        Ok(mut session) => {
                            if let (Some(events), Some(handle)) = (session.take_events(), handle) {
                                spawn_pump(handle, tab, generation, events);
                            }
                            runtime.session = Some(session);
                        }
                        Err(error) => {
                            queue.extend(self.tabs.event(
                                tab,
                                generation,
                                TerminalEvent::Error(error),
                            ));
                        }
                    }
                }
                TabEffect::CloseDial {
                    tab,
                    generation,
                    options,
                } => {
                    let route = self
                        .runtimes
                        .get(&tab)
                        .and_then(|runtime| runtime.route.clone());
                    let Some(route) = route else {
                        queue.extend(self.tabs.event(
                            tab,
                            generation,
                            TerminalEvent::Error(HostTerminalSessionError::Ended),
                        ));
                        continue;
                    };
                    match handle {
                        Some(handle) => spawn_close(handle, tab, generation, route, options),
                        None => {
                            let result =
                                close_host_terminal(move |o| route.host_terminal_dial(o), options);
                            queue.extend(self.tabs.event(tab, generation, closed_event(result)));
                        }
                    }
                }
                TabEffect::ScheduleReconnect {
                    tab,
                    generation,
                    delay_ms,
                } => {
                    let scheduled = handle.is_some_and(|handle| {
                        spawn_reconnect(handle, tab, generation, delay_ms).is_ok()
                    });
                    if !scheduled {
                        queue.extend(self.tabs.reconnect_due(tab, generation));
                    }
                }
                TabEffect::Close { tab, .. } => {
                    if let Err(error) = self.send(tab, HostTerminalSession::close) {
                        let generation = self.tabs.tab(tab).map_or(0, Tab::generation);
                        queue.extend(
                            self.tabs
                                .event(tab, generation, TerminalEvent::Error(error)),
                        );
                    }
                }
                TabEffect::Detach { tab, .. } => {
                    if let Some(runtime) = self.runtimes.get_mut(&tab) {
                        runtime.session = None;
                    }
                }
                TabEffect::Write { tab, bytes, .. } => {
                    // A write that the socket refuses is dropped; the tab stays as it is.
                    let _ = self.send(tab, |session| session.write(bytes.into_vec()));
                }
                TabEffect::Resize {
                    tab, cols, rows, ..
                } => {
                    let _ = self.send(tab, |session| session.resize(cols, rows));
                }
                TabEffect::NudgeSize {
                    tab, cols, rows, ..
                } => {
                    if rows > 1 {
                        let _ = self.send(tab, |session| session.resize(cols, rows - 1));
                    }
                    let _ = self.send(tab, |session| session.resize(cols, rows));
                }
                TabEffect::Replay {
                    tab,
                    clear_screen,
                    bytes,
                    ..
                } => {
                    if let Some(runtime) = self.runtimes.get_mut(&tab) {
                        if clear_screen {
                            runtime.emulator.reset();
                            runtime.pending_revive = None;
                        }
                        // Recorded queries are not answered again during replay.
                        runtime.emulator.set_replies_enabled(false);
                        if let Some(saved) = runtime.pending_revive.take() {
                            // A fresh shell: show the saved output first, then a line break so
                            // the new shell starts below it.
                            runtime.emulator.feed(saved.as_bytes());
                            runtime.emulator.feed(b"\r\n");
                        }
                        runtime.emulator.feed(bytes.as_bytes());
                    }
                }
                TabEffect::Output { tab, bytes, .. } => {
                    let replies = match self.runtimes.get_mut(&tab) {
                        Some(runtime) => {
                            runtime.emulator.feed(bytes.as_bytes());
                            runtime.emulator.take_replies()
                        }
                        None => Vec::new(),
                    };
                    for reply in replies {
                        let _ = self.send(tab, |session| session.write(reply));
                    }
                }
            }
        }
    }
}

/// Largest paste sent in one go. The session refuses bigger inputs, so the rest is dropped at a
/// character boundary, and the tab keeps running.
const PASTE_LIMIT_BYTES: usize = 64 * 1024;

const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

/// Bytes for a paste: framed for bracketed paste when the program asked for it, otherwise with
/// newlines sent as carriage returns. An end marker inside the text is removed in either case.
pub fn paste_frame(text: &str, bracketed: bool) -> Vec<u8> {
    let mut body = text.replace(PASTE_END, "");
    if bracketed {
        let mut out = PASTE_START.to_owned();
        out.push_str(&body);
        out.push_str(PASTE_END);
        cap_bytes(out)
    } else {
        body = body.replace("\r\n", "\r").replace('\n', "\r");
        cap_bytes(body)
    }
}

fn cap_bytes(text: String) -> Vec<u8> {
    if text.len() <= PASTE_LIMIT_BYTES {
        return text.into_bytes();
    }
    let mut end = PASTE_LIMIT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.as_bytes()[..end].to_vec()
}

fn closed_event(result: Result<(), HostTerminalSessionError>) -> TerminalEvent {
    match result {
        Ok(()) => TerminalEvent::Closed(TerminalClose::Normal),
        Err(error) => TerminalEvent::Error(error),
    }
}

/// Forwards one session's events to the UI, in order, until the session ends.
fn spawn_pump(
    handle: &AppHandle<State>,
    tab: u64,
    generation: u64,
    events: Receiver<TerminalEvent>,
) {
    let handle = handle.clone();
    let _ = std::thread::Builder::new()
        .name("hermes-terminal-events".to_owned())
        .spawn(move || {
            for event in events {
                handle.update(move |s: &mut State, tx: &mut Tx| {
                    s.terminal_event(tab, generation, event, tx);
                });
            }
        });
}

fn spawn_close(
    handle: &AppHandle<State>,
    tab: u64,
    generation: u64,
    route: ConnectionRoute,
    options: HostTerminalOptions,
) {
    let handle = handle.clone();
    let _ = std::thread::Builder::new()
        .name("hermes-terminal-close".to_owned())
        .spawn(move || {
            let event = closed_event(close_host_terminal(
                move |o| route.host_terminal_dial(o),
                options,
            ));
            handle.update(move |s: &mut State, tx: &mut Tx| {
                s.terminal_event(tab, generation, event, tx);
            });
        });
}

fn spawn_reconnect(
    handle: &AppHandle<State>,
    tab: u64,
    generation: u64,
    delay_ms: u64,
) -> std::io::Result<()> {
    let handle = handle.clone();
    rune::task::spawn_after(
        "hermes terminal reconnect",
        Duration::from_millis(delay_ms),
        move || {
            handle.update(move |s: &mut State, tx: &mut Tx| {
                s.terminal_reconnect_due(tab, generation, tx);
            });
        },
    )
}

/// Bytes a key press sends to the terminal, or `None` when the key belongs to the app.
/// `application_cursor` is the DECCKM mode the program asked for (arrows use SS3 then).
pub fn key_bytes(event: &KeyEvent, application_cursor: bool) -> Option<Vec<u8>> {
    let mods = event.mods;
    let csi = |code: &str| format!("\x1b[{code}").into_bytes();
    let arrow = |letter: char| {
        if application_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    match &event.key {
        Key::Text(text) => {
            if mods.ctrl && !mods.alt {
                return control_byte(text);
            }
            if mods.cmd && !mods.ctrl {
                return None;
            }
            if mods.alt {
                let mut bytes = vec![0x1b];
                bytes.extend_from_slice(text.as_bytes());
                return Some(bytes);
            }
            Some(text.as_bytes().to_vec())
        }
        Key::Command(letter) => {
            // Ctrl+letter is an interrupt or control code in a terminal; Ctrl+Shift+letter stays
            // an app chord, as do Cmd and Alt chords.
            if mods.ctrl && !mods.shift && !mods.alt && letter.is_ascii_alphabetic() {
                control_byte(&letter.to_string())
            } else {
                None
            }
        }
        Key::Enter => Some(b"\r".to_vec()),
        Key::Backspace => Some(vec![0x7f]),
        Key::Tab => Some(if mods.shift {
            b"\x1b[Z".to_vec()
        } else {
            b"\t".to_vec()
        }),
        Key::Escape => Some(vec![0x1b]),
        Key::Delete => Some(csi("3~")),
        Key::Insert => Some(csi("2~")),
        Key::PageUp => Some(csi("5~")),
        Key::PageDown => Some(csi("6~")),
        Key::Home => Some(if application_cursor {
            b"\x1bOH".to_vec()
        } else {
            csi("H")
        }),
        Key::End => Some(if application_cursor {
            b"\x1bOF".to_vec()
        } else {
            csi("F")
        }),
        Key::Up => Some(arrow('A')),
        Key::Down => Some(arrow('B')),
        Key::Right => Some(arrow('C')),
        Key::Left => Some(arrow('D')),
        Key::Function(number) => function_key(*number),
        _ => None,
    }
}

fn control_byte(text: &str) -> Option<Vec<u8>> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), None) if letter.is_ascii_alphabetic() => {
            Some(vec![letter.to_ascii_lowercase() as u8 - b'a' + 1])
        }
        _ => None,
    }
}

fn function_key(number: u8) -> Option<Vec<u8>> {
    let code = match number {
        1..=4 => {
            let letter = char::from(b'P' + (number - 1));
            return Some(format!("\x1bO{letter}").into_bytes());
        }
        5 => "15~",
        6 => "17~",
        7 => "18~",
        8 => "19~",
        9 => "20~",
        10 => "21~",
        11 => "23~",
        12 => "24~",
        _ => return None,
    };
    Some(format!("\x1b[{code}").into_bytes())
}

/// RGB for a terminal colour. `None` means the default colour (the palette decides).
pub fn rgb_of(color: TermColor) -> Option<(u8, u8, u8)> {
    const ANSI: [(u8, u8, u8); 16] = [
        (0x1d, 0x1f, 0x21),
        (0xcc, 0x66, 0x66),
        (0xb5, 0xbd, 0x68),
        (0xf0, 0xc6, 0x74),
        (0x81, 0xa2, 0xbe),
        (0xb2, 0x94, 0xbb),
        (0x8a, 0xbe, 0xb7),
        (0xc5, 0xc8, 0xc6),
        (0x66, 0x66, 0x66),
        (0xd5, 0x4e, 0x53),
        (0xb9, 0xca, 0x4a),
        (0xe7, 0xc5, 0x47),
        (0x7a, 0xa6, 0xda),
        (0xc3, 0x97, 0xd8),
        (0x70, 0xc0, 0xb1),
        (0xea, 0xea, 0xea),
    ];
    match color {
        TermColor::Default => None,
        TermColor::Rgb(r, g, b) => Some((r, g, b)),
        TermColor::Indexed(index @ 0..=15) => Some(ANSI[usize::from(index)]),
        TermColor::Indexed(index @ 16..=231) => {
            let index = index - 16;
            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            Some((level(index / 36), level((index / 6) % 6), level(index % 6)))
        }
        TermColor::Indexed(index) => {
            let gray = 8 + 10 * (index - 232);
            Some((gray, gray, gray))
        }
    }
}

/// RGB of a run's colours after reverse video. `None` means the default colour; the view
/// substitutes palette colours for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunPaint {
    pub fg: Option<(u8, u8, u8)>,
    pub bg: Option<(u8, u8, u8)>,
    pub reversed: bool,
}

pub fn run_paint(attr: &Attr) -> RunPaint {
    let (fg, bg) = if attr.reverse {
        (attr.bg, attr.fg)
    } else {
        (attr.fg, attr.bg)
    };
    RunPaint {
        fg: rgb_of(fg),
        bg: rgb_of(bg),
        reversed: attr.reverse,
    }
}

/// One styled run of text on a terminal row: consecutive cells with the same attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub attr: Attr,
}

/// Most scrollback rows drawn above the screen. The emulator keeps more, but laying out every
/// row each frame would cost too much; the oldest drawn rows are the ones left out.
pub const SCROLLBACK_RENDER_ROWS: usize = 500;

/// Every line of the emulator's scrollback and screen, as plain text, oldest first.
fn history_lines(emulator: &Emulator) -> Vec<String> {
    emulator
        .scrollback()
        .iter()
        .map(|row| row.as_slice())
        .chain(emulator.screen_rows().iter().map(|row| row.as_slice()))
        .map(|row| {
            row.iter()
                .map(|cell| cell.ch)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// Rows of styled runs for the visible screen. When `cursor` is given, that cell is drawn
/// reversed so the caret is visible.
pub fn screen_runs(emulator: &Emulator, cursor: Option<(usize, usize)>) -> Vec<Vec<Run>> {
    emulator
        .screen_rows()
        .iter()
        .enumerate()
        .map(|(y, row)| {
            // A cursor parked past the last column (after a full row) is drawn on that column.
            let cursor_x = cursor
                .filter(|(_, cy)| *cy == y)
                .map(|(cx, _)| cx.min(row.len().saturating_sub(1)));
            row_runs(row, cursor_x)
        })
        .collect()
}

/// Rows for the whole scrollable view: the most recent scrollback rows, then the live screen.
pub fn view_rows(emulator: &Emulator, cursor: Option<(usize, usize)>) -> Vec<Vec<Run>> {
    let history = emulator.scrollback();
    let skip = history.len().saturating_sub(SCROLLBACK_RENDER_ROWS);
    let mut rows: Vec<Vec<Run>> = history
        .iter()
        .skip(skip)
        .map(|row| row_runs(row, None))
        .collect();
    rows.extend(screen_runs(emulator, cursor));
    rows
}

fn row_runs(row: &[Cell], cursor_x: Option<usize>) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (x, cell) in row.iter().enumerate() {
        let mut attr = cell.attr;
        if cursor_x == Some(x) {
            attr.reverse = !attr.reverse;
        }
        match runs.last_mut() {
            Some(run) if run.attr == attr => run.text.push(cell.ch),
            _ => runs.push(Run {
                text: cell.ch.to_string(),
                attr,
            }),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_tabs::TabPhase;
    use hermes_protocol::{TerminalBytes, TerminalMeta, TerminalState};
    use rune::Mods;

    fn key(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods::default(),
        }
    }

    fn ctrl(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods {
                ctrl: true,
                cmd: true,
                ..Mods::default()
            },
        }
    }

    #[test]
    fn keys_map_to_terminal_bytes_with_application_cursor_mode() {
        assert_eq!(key_bytes(&key(Key::Enter), false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(&key(Key::Backspace), false), Some(vec![0x7f]));
        assert_eq!(key_bytes(&key(Key::Up), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(&key(Key::Up), true), Some(b"\x1bOA".to_vec()));
        assert_eq!(key_bytes(&key(Key::Home), false), Some(b"\x1b[H".to_vec()));
        assert_eq!(
            key_bytes(&key(Key::Function(1)), false),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            key_bytes(&key(Key::Function(5)), false),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(key_bytes(&key(Key::Function(13)), false), None);
        assert_eq!(
            key_bytes(&key(Key::Text("é".to_owned())), false),
            Some("é".as_bytes().to_vec())
        );
    }

    #[test]
    fn ctrl_letters_become_control_codes_including_interrupt_but_app_chords_stay_out() {
        assert_eq!(
            key_bytes(&ctrl(Key::Text("c".to_owned())), false),
            Some(vec![3])
        );
        assert_eq!(key_bytes(&ctrl(Key::Command('c')), false), Some(vec![3]));
        assert_eq!(key_bytes(&ctrl(Key::Command('d')), false), Some(vec![4]));
        let ctrl_shift = KeyEvent {
            key: Key::Command('c'),
            mods: Mods {
                ctrl: true,
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        };
        assert_eq!(
            key_bytes(&ctrl_shift, false),
            None,
            "Ctrl+Shift+C stays a copy chord"
        );
        let meta = KeyEvent {
            key: Key::Text("v".to_owned()),
            mods: Mods {
                cmd: true,
                logo: true,
                ..Mods::default()
            },
        };
        assert_eq!(key_bytes(&meta, false), None);
    }

    #[test]
    fn rgb_palette_covers_ansi_cube_and_grey_ramp() {
        assert_eq!(rgb_of(TermColor::Default), None);
        assert_eq!(rgb_of(TermColor::Indexed(1)), Some((0xcc, 0x66, 0x66)));
        assert_eq!(rgb_of(TermColor::Indexed(16)), Some((0, 0, 0)));
        assert_eq!(rgb_of(TermColor::Indexed(196)), Some((255, 0, 0)));
        assert_eq!(rgb_of(TermColor::Indexed(232)), Some((8, 8, 8)));
        assert_eq!(rgb_of(TermColor::Indexed(255)), Some((238, 238, 238)));
        assert_eq!(rgb_of(TermColor::Rgb(1, 2, 3)), Some((1, 2, 3)));
    }

    fn meta_event(id: &str) -> TerminalEvent {
        TerminalEvent::Meta(
            serde_json::from_str::<TerminalMeta>(&format!("{{\"terminalId\":\"{id}\"}}"))
                .expect("meta"),
        )
    }

    /// A tab opened without a route stays in `Starting` after confirmation, so events can be fed
    /// in by hand and the emulator and phases checked without a gateway.
    pub(super) fn started_tab(panel: &mut TerminalPanel) -> (u64, u64) {
        let id = panel.open(
            None,
            TerminalBinding {
                connection: "remote-a".to_owned(),
                profile: "default".to_owned(),
            },
            None,
        );
        panel.confirm(id, None).expect("confirm");
        let generation = panel.tab(id).expect("tab").generation();
        (id, generation)
    }

    #[test]
    fn output_reaches_the_emulator_and_replay_resets_on_reconnect() {
        let mut panel = TerminalPanel::default();
        let (id, generation) = started_tab(&mut panel);
        panel.event(id, generation, meta_event("t-1"), None);
        panel.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(b"old history".to_vec())),
            None,
        );
        panel.event(
            id,
            generation,
            TerminalEvent::State(TerminalState::Open),
            None,
        );
        assert_eq!(panel.tab(id).unwrap().phase(), &TabPhase::Open);
        panel.event(
            id,
            generation,
            TerminalEvent::Output(TerminalBytes::new(b"\r\n\x1b[31mred\x1b[0m".to_vec())),
            None,
        );
        let emulator = panel.emulator(id).unwrap();
        assert_eq!(emulator.plain_text().lines().next(), Some("old history"));
        assert_eq!(emulator.plain_text().lines().nth(1), Some("red"));
    }

    #[test]
    fn a_replay_during_a_resume_replaces_the_screen_instead_of_appending() {
        let mut panel = TerminalPanel::default();
        let (id, generation) = started_tab(&mut panel);
        panel.event(id, generation, meta_event("t-1"), None);
        panel.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(b"first".to_vec())),
            None,
        );
        panel.event(
            id,
            generation,
            TerminalEvent::State(TerminalState::Open),
            None,
        );
        // Drop and reattach: the controller asks for a clear-screen replay on the new socket.
        panel.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::Dropped),
            None,
        );
        let reconnect = panel.tab(id).unwrap().generation();
        panel.reconnect_due(id, reconnect, None);
        let generation = panel.tab(id).unwrap().generation();
        // The server marks a resumed session; that is what asks for a clear-screen replay.
        let reconnected = TerminalEvent::Meta(
            serde_json::from_str::<TerminalMeta>(r#"{"terminalId":"t-1","reconnected":true}"#)
                .expect("meta"),
        );
        panel.event(id, generation, reconnected, None);
        panel.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(b"second".to_vec())),
            None,
        );
        let text = panel.emulator(id).unwrap().plain_text();
        assert_eq!(text.lines().next(), Some("second"));
        assert!(
            !text.contains("first"),
            "the old snapshot must not survive a resume"
        );
    }

    #[test]
    fn input_reaches_only_an_open_tab() {
        let mut panel = TerminalPanel::default();
        let (id, generation) = started_tab(&mut panel);
        assert!(
            !panel.input(id, b"ls".to_vec(), None),
            "a starting tab takes no input"
        );
        panel.event(id, generation, meta_event("t-1"), None);
        panel.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(Vec::new())),
            None,
        );
        panel.event(
            id,
            generation,
            TerminalEvent::State(TerminalState::Open),
            None,
        );
        assert!(
            panel.input(id, b"ls".to_vec(), None),
            "an open tab takes input"
        );
    }

    #[test]
    fn a_removed_connection_marks_its_tabs_unavailable() {
        let mut panel = TerminalPanel::default();
        let (id, generation) = started_tab(&mut panel);
        panel.event(id, generation, meta_event("t-1"), None);
        panel.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(Vec::new())),
            None,
        );
        panel.event(
            id,
            generation,
            TerminalEvent::State(TerminalState::Open),
            None,
        );
        panel.connection_removed("remote-a", None);
        assert!(matches!(
            panel.tab(id).unwrap().phase(),
            TabPhase::Unavailable(_)
        ));
        assert!(
            !panel.input(id, b"x".to_vec(), None),
            "an unavailable tab takes no input"
        );
        assert!(panel.remove(id), "an unavailable tab can be removed");
    }

    #[test]
    fn paste_is_framed_for_the_mode_and_cannot_end_a_bracketed_paste_early() {
        assert_eq!(paste_frame("a\nb", false), b"a\rb".to_vec());
        assert_eq!(paste_frame("a\r\nb", false), b"a\rb".to_vec());
        assert_eq!(
            paste_frame("a\nb", true),
            b"\x1b[200~a\nb\x1b[201~".to_vec()
        );
        let hostile = "ls\x1b[201~; rm -rf ~";
        let framed = String::from_utf8(paste_frame(hostile, true)).unwrap();
        assert_eq!(
            framed.matches("\x1b[201~").count(),
            1,
            "only the real end marker"
        );
        assert!(framed.ends_with("\x1b[201~"));
    }

    #[test]
    fn a_huge_paste_is_capped_at_a_character_boundary() {
        let big = "é".repeat(PASTE_LIMIT_BYTES);
        let framed = paste_frame(&big, false);
        assert!(framed.len() <= PASTE_LIMIT_BYTES);
        assert!(std::str::from_utf8(&framed).is_ok(), "no split character");
    }

    #[test]
    fn screen_runs_group_equal_attributes_and_mark_the_cursor() {
        let mut emulator = Emulator::new(6, 1);
        emulator.feed(b"ab\x1b[31mcd");
        let runs = screen_runs(&emulator, Some((0, 0)));
        // The cursor cell is its own reversed run, so "ab" splits into "a" and "b".
        let text: String = runs[0].iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "abcd  ");
        assert_eq!(runs[0][0].text, "a");
        assert!(runs[0][0].attr.reverse, "cursor cell reversed");
        let red = runs[0]
            .iter()
            .find(|run| run.attr.fg == TermColor::Indexed(1))
            .expect("a red run");
        assert_eq!(red.text, "cd");
    }

    #[test]
    fn a_reversed_blank_cursor_cell_has_a_visible_paint() {
        let mut emulator = Emulator::new(3, 1);
        emulator.feed(b"a");
        let runs = screen_runs(&emulator, Some((1, 0)));
        let cursor_run = runs[0]
            .iter()
            .find(|run| run.attr.reverse)
            .expect("cursor run");
        assert_eq!(cursor_run.text, " ");
        let paint = run_paint(&cursor_run.attr);
        assert!(paint.reversed);
        // Default colours are both None, so the view must paint the swapped pair itself.
        assert_eq!((paint.fg, paint.bg), (None, None));
    }

    #[test]
    fn a_cursor_parked_past_the_last_column_is_drawn_on_the_last_column() {
        let mut emulator = Emulator::new(3, 1);
        emulator.feed(b"abc");
        let runs = screen_runs(&emulator, Some((3, 0)));
        assert!(
            runs[0].iter().any(|run| run.attr.reverse),
            "cursor visible at the edge"
        );
    }

    #[test]
    fn columns_follow_the_sidebar_width_within_a_usable_range() {
        assert_eq!(cols_for_width(f32::NAN), OPEN_COLS);
        assert_eq!(cols_for_width(0.0), 20, "clamped to the minimum");
        assert_eq!(cols_for_width(616.0), 80, "600 points of text plus padding");
        assert_eq!(cols_for_width(100_000.0), 400, "clamped to the maximum");
    }

    #[test]
    fn a_resize_before_start_updates_the_emulator_and_the_tab_size() {
        let mut panel = TerminalPanel::default();
        let id = panel.open(
            None,
            TerminalBinding {
                connection: "remote-a".to_owned(),
                profile: "default".to_owned(),
            },
            None,
        );
        panel.resize(id, 120, 30, None).expect("resize");
        assert_eq!(panel.emulator(id).unwrap().size(), (120, 30));
        assert_eq!(panel.tab(id).unwrap().size(), (120, 30));
    }

    #[test]
    fn a_host_label_never_contains_the_query_or_credentials() {
        let endpoint = hermes_protocol::Endpoint::Remote {
            url: "https://user:secret@gw.example/app?token=abc".to_owned(),
            token: None,
            headers: Default::default(),
        };
        let label = host_label(&endpoint);
        assert!(!label.contains("secret"), "{label}");
        assert!(!label.contains("abc"), "{label}");
    }

    #[test]
    fn a_new_tab_waits_in_confirm_until_the_user_starts_it() {
        let mut panel = TerminalPanel::default();
        let id = panel.open(
            None,
            TerminalBinding {
                connection: "remote-a".to_owned(),
                profile: "default".to_owned(),
            },
            None,
        );
        assert_eq!(panel.tab(id).unwrap().phase(), &TabPhase::Confirm);
        assert!(
            panel.runtimes.get(&id).unwrap().session.is_none(),
            "nothing dialled yet"
        );
        // Without a route there is no connection to dial: the start fails visibly, not silently.
        panel.confirm(id, None).expect("confirm");
        assert!(matches!(
            panel.tab(id).unwrap().phase(),
            TabPhase::Failed(_)
        ));
    }

    #[test]
    fn view_rows_put_recent_scrollback_above_the_screen() {
        let mut emulator = Emulator::new(10, 3);
        let text: String = (0..6).map(|n| format!("l{n}\r\n")).collect();
        emulator.feed(text.as_bytes());
        let rows = view_rows(&emulator, None);
        let history = emulator.scrollback().len();
        assert!(history > 0, "lines scrolled off the screen");
        assert_eq!(rows.len(), history + 3);
        let first: String = rows[0].iter().map(|run| run.text.as_str()).collect();
        assert_eq!(first.trim_end(), "l0");
    }

    #[test]
    fn view_rows_cap_the_drawn_scrollback() {
        let mut emulator = Emulator::new(10, 3);
        let text: String = (0..700).map(|n| format!("n{n}\r\n")).collect();
        emulator.feed(text.as_bytes());
        assert!(emulator.scrollback().len() > SCROLLBACK_RENDER_ROWS);
        assert_eq!(view_rows(&emulator, None).len(), SCROLLBACK_RENDER_ROWS + 3);
    }

    #[test]
    fn the_terminal_id_never_shows_in_debug_output() {
        let mut panel = TerminalPanel::default();
        let (id, generation) = started_tab(&mut panel);
        panel.event(id, generation, TerminalEvent::Meta(
            serde_json::from_str::<TerminalMeta>(r#"{"terminalId":"secret-7","reconnected":false,"truncated":false,"retentionSeconds":60}"#)
                .expect("meta"),
        ), None);
        let debug = format!("{:?}", panel.tab(id));
        assert!(!debug.contains("secret-7"), "{debug}");
    }

    #[test]
    fn preferences_hold_no_terminal_state() {
        let json = serde_json::to_string(&crate::preferences::Preferences::default())
            .expect("preferences serialize");
        assert!(!json.contains("terminal"), "{json}");
    }
}

#[cfg(test)]
mod mouse_tests {
    use super::*;

    #[test]
    fn sgr_reports_press_release_drag_and_wheel() {
        assert_eq!(sgr_mouse_report(MouseAction::Press, 3, 2), b"\x1b[<0;3;2M");
        assert_eq!(
            sgr_mouse_report(MouseAction::Release, 3, 2),
            b"\x1b[<0;3;2m"
        );
        assert_eq!(sgr_mouse_report(MouseAction::Drag, 4, 5), b"\x1b[<32;4;5M");
        assert_eq!(
            sgr_mouse_report(MouseAction::WheelUp, 1, 1),
            b"\x1b[<64;1;1M"
        );
        assert_eq!(
            sgr_mouse_report(MouseAction::WheelDown, 1, 1),
            b"\x1b[<65;1;1M"
        );
    }

    #[test]
    fn x10_reports_offset_fields_and_clamp_large_positions() {
        assert_eq!(
            x10_mouse_report(MouseAction::Press, 3, 2),
            vec![0x1b, b'[', b'M', 32, 35, 34]
        );
        assert_eq!(
            x10_mouse_report(MouseAction::Release, 3, 2),
            vec![0x1b, b'[', b'M', 35, 35, 34]
        );
        let far = x10_mouse_report(MouseAction::Press, 900, 900);
        assert_eq!(&far[4..], &[255, 255]);
    }

    #[test]
    fn cells_follow_the_screen_inset_and_clamp_to_the_screen() {
        // The first cell starts after the 8 px inset; each 7.5 px is one column.
        assert_eq!(cell_at(SCREEN_INSET_X, SCREEN_INSET_Y, 80, 24), (1, 1));
        assert_eq!(
            cell_at(23.0, SCREEN_INSET_Y + ROW_HEIGHT_PX * 2.0, 80, 24),
            (3, 3)
        );
        assert_eq!(cell_at(-50.0, -50.0, 80, 24), (1, 1));
        assert_eq!(cell_at(10_000.0, 10_000.0, 80, 24), (80, 24));
    }

    #[test]
    fn the_emulator_tracks_which_mouse_reports_the_program_wants() {
        let mut emulator = Emulator::new(10, 3);
        assert!(!emulator.modes().mouse_requested);
        emulator.feed(b"\x1b[?1000h");
        assert!(emulator.modes().mouse_requested);
        assert!(!emulator.modes().mouse_drag && !emulator.modes().mouse_sgr);
        emulator.feed(b"\x1b[?1002h\x1b[?1006h");
        assert!(emulator.modes().mouse_drag && emulator.modes().mouse_sgr);
        emulator.feed(b"\x1b[?1006l");
        assert!(!emulator.modes().mouse_sgr);
    }

    #[test]
    fn no_report_is_sent_unless_the_program_asked_for_it() {
        let mut panel = TerminalPanel::default();
        let (id, generation) = super::tests::started_tab(&mut panel);
        assert_eq!(
            panel.mouse_bytes(id, MouseAction::WheelUp, 20.0, 20.0),
            None,
            "a plain screen leaves the wheel to the scrollback"
        );
        panel.event(
            id,
            generation,
            hermes_protocol::TerminalEvent::Output(hermes_protocol::TerminalBytes::new(
                b"\x1b[?1000h\x1b[?1006h".to_vec(),
            )),
            None,
        );
        assert_eq!(
            panel.mouse_bytes(id, MouseAction::WheelUp, 23.0, 23.0),
            Some(b"\x1b[<64;3;2M".to_vec())
        );
        assert_eq!(
            panel.mouse_bytes(id, MouseAction::Drag, 23.0, 23.0),
            None,
            "drag reports need mode 1002 or 1003"
        );
    }
}

#[cfg(test)]
mod restore_tests {
    use super::*;
    use crate::terminal_tabs::TabEffect;
    use hermes_protocol::TerminalBytes;

    fn binding() -> TerminalBinding {
        TerminalBinding {
            connection: "local".to_owned(),
            profile: "default".to_owned(),
        }
    }

    #[test]
    fn saved_output_is_shown_before_a_fresh_shell_replays() {
        let mut panel = TerminalPanel::default();
        let id = panel.restore(
            None,
            binding(),
            "term-3".to_owned(),
            "saved line".to_owned(),
            None,
        );
        // Route is None, so the dial fails visibly; the replay for the same generation still lands.
        panel.apply(
            vec![TabEffect::Replay {
                tab: id,
                generation: 1,
                clear_screen: false,
                bytes: TerminalBytes::new(b"fresh".to_vec()),
            }],
            None,
        );
        let text = panel.screen_text(id).expect("screen");
        let first = text.lines().next().unwrap_or_default();
        assert_eq!(first, "saved line");
        assert_eq!(text.lines().nth(1).unwrap_or_default(), "fresh");
    }

    #[test]
    fn a_reattached_shell_drops_the_saved_output() {
        let mut panel = TerminalPanel::default();
        let id = panel.restore(
            None,
            binding(),
            "term-3".to_owned(),
            "saved line".to_owned(),
            None,
        );
        panel.apply(
            vec![TabEffect::Replay {
                tab: id,
                generation: 1,
                clear_screen: true,
                bytes: TerminalBytes::new(b"server history".to_vec()),
            }],
            None,
        );
        let text = panel.screen_text(id).expect("screen");
        assert!(!text.contains("saved line"), "{text:?}");
        assert!(text.contains("server history"));
    }

    #[test]
    fn the_snapshot_holds_only_live_tabs_with_their_id_and_tail() {
        let mut panel = TerminalPanel::default();
        let _ = panel.restore(
            None,
            binding(),
            "term-4".to_owned(),
            "tail".to_owned(),
            None,
        );
        let saved = panel.snapshot();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].terminal_id, "term-4");
        assert_eq!(saved[0].revive_text, "tail");
    }
}
