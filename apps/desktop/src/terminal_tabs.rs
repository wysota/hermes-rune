//! Host terminal tabs: the state machine that decides what each tab does next.
//!
//! Events, timer firings and user actions go in; [`TabEffect`]s come out (dial, write, resize,
//! schedule a reconnect, close, detach). This module has no network, threads or UI. The
//! integration layer runs the effects against `HostTerminalSession` and feeds results back.
//!
//! Rules:
//! * A tab is pinned to the connection and profile it was opened with. Changing the active chat
//!   connection never moves it, and a removed connection makes it `Unavailable` (no fallback).
//! * Every dial starts a new generation. Events and timers from an older generation are dropped,
//!   so a late event cannot change another attempt or a closed tab.
//! * Reconnect only after a transient drop and only with a known terminal id, with exponential
//!   backoff and a limit. Close codes 4401/4403/4404/4408/4409/4410 and 1013 never retry.
//! * Terminal ids, output and sizes are kept in memory only. Nothing here implements
//!   `Serialize`, so preferences and backups cannot receive them. `Debug` hides the id.
#![allow(dead_code)] // Resize, reattach-by-view and connection-change paths are not wired to the view yet; tests cover them.

use std::fmt;

use hermes_protocol::{
    HostTerminalOptions, HostTerminalSessionError, TerminalBytes, TerminalClose, TerminalEvent,
    TerminalState,
};

/// Reconnect attempts before the tab fails with a message.
pub const MAX_RECONNECT_ATTEMPTS: u32 = 5;
/// First backoff delay; each attempt doubles it.
pub const RECONNECT_BASE_MS: u64 = 500;
/// Upper bound for one backoff delay.
pub const RECONNECT_MAX_MS: u64 = 8_000;

/// Connection and profile a tab is bound to at open time. Never changes afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalBinding {
    pub connection: String,
    pub profile: String,
}

/// Server terminal id, kept in memory only. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
struct TerminalId(String);

impl fmt::Debug for TerminalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<set>")
    }
}

/// How a tab ended when it is closed for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabEnd {
    /// Closed by the user through the close action.
    Normal,
    /// This viewer detached (app exit); the server keeps the session for retention.
    Detached,
    /// The shell exited by itself.
    ProcessExited,
}

/// Why a tab stopped without retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// 4403: policy, identity or profile refused.
    Forbidden,
    /// 4404: host terminal is turned off on the gateway.
    Disabled,
    /// 4408: peer not allowed.
    PeerNotAllowed,
    /// 1013: session limit for this identity.
    CapacityFull,
}

/// Why a tab is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    /// The connection this tab was bound to is gone. No local fallback exists.
    ConnectionRemoved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabPhase {
    /// Waiting for the user to confirm host, profile and start directory.
    Confirm,
    Starting,
    Open,
    Reconnecting {
        attempt: u32,
    },
    Closing,
    Closed(TabEnd),
    /// Another view holds the session. Only an explicit user action reattaches.
    TakenOver,
    /// Sign-in is needed before the terminal can continue.
    NeedsSignIn,
    Stopped(StopReason),
    /// The session or profile expired or was removed.
    Expired,
    Unavailable(UnavailableReason),
    /// Ended with a safe message. A close that failed to confirm can be retried.
    Failed(String),
}

/// A tab in the controller. Fields are read through accessors so terminal ids stay private.
#[derive(Debug, Clone)]
pub struct Tab {
    id: u64,
    binding: TerminalBinding,
    phase: TabPhase,
    generation: u64,
    terminal_id: Option<TerminalId>,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    input_enabled: bool,
    reconnect_attempts: u32,
    notice: Option<String>,
    last_reconnected: bool,
    last_truncated: bool,
    /// Started from a saved terminal id (relaunch). An expired id falls back to a new shell once.
    resumed: bool,
}

impl Tab {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn binding(&self) -> &TerminalBinding {
        &self.binding
    }

    pub fn phase(&self) -> &TabPhase {
        &self.phase
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    pub fn input_enabled(&self) -> bool {
        self.input_enabled
    }

    /// Short, safe status line for the tab (never contains the terminal id or output).
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn has_terminal_id(&self) -> bool {
        self.terminal_id.is_some()
    }

    /// The gateway's terminal id, for the saved-tabs file only. Never shown or logged.
    pub(crate) fn saved_terminal_id(&self) -> Option<&str> {
        self.terminal_id.as_ref().map(|id| id.0.as_str())
    }

    /// Live tabs keep their id in the saved file (a tab that ended is never saved).
    pub(crate) fn is_live_for_save(&self) -> bool {
        self.terminal_id.is_some() && !is_final(&self.phase)
    }

    /// Whether the last session was a reattach of an existing shell (the server replays it).
    pub fn last_reconnected(&self) -> bool {
        self.last_reconnected
    }
}

/// Work for the integration layer. Every effect carries the generation it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabEffect {
    /// Start a socket (new session, reattach or reconnect) with these options.
    Dial {
        tab: u64,
        generation: u64,
        options: HostTerminalOptions,
    },
    /// Run this one-shot close action for an attached session. Used when the user closes a tab
    /// that is between sockets.
    CloseDial {
        tab: u64,
        generation: u64,
        options: HostTerminalOptions,
    },
    /// Fire `reconnect_due` for this generation after the delay.
    ScheduleReconnect {
        tab: u64,
        generation: u64,
        delay_ms: u64,
    },
    /// Send the close action on the live socket.
    Close { tab: u64, generation: u64 },
    /// Detach the live socket and keep the server session.
    Detach { tab: u64, generation: u64 },
    /// User input for the live socket.
    Write {
        tab: u64,
        generation: u64,
        bytes: TerminalBytes,
    },
    /// Resize the live socket.
    Resize {
        tab: u64,
        generation: u64,
        cols: u16,
        rows: u16,
    },
    /// Terminal output bytes for the view.
    Output {
        tab: u64,
        generation: u64,
        bytes: TerminalBytes,
    },
    /// Snapshot replay after the metadata. `clear_screen` is set on reconnect so the snapshot
    /// replaces the screen instead of being appended to it.
    Replay {
        tab: u64,
        generation: u64,
        clear_screen: bool,
        bytes: TerminalBytes,
    },
    /// Shrink the rows by one and back, so a full-screen program redraws after a truncated replay.
    NudgeSize {
        tab: u64,
        generation: u64,
        cols: u16,
        rows: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabError {
    UnknownTab,
    /// The action is not allowed in the tab's current phase.
    WrongPhase,
}

/// Every host terminal tab in the app.
#[derive(Debug, Default)]
pub struct TerminalTabs {
    tabs: Vec<Tab>,
    next_id: u64,
}

impl TerminalTabs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// Opens a tab in `Confirm`. Nothing touches the network until [`Self::confirm`].
    pub fn open(
        &mut self,
        binding: TerminalBinding,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.tabs.push(Tab {
            id,
            binding,
            phase: TabPhase::Confirm,
            generation: 0,
            terminal_id: None,
            cols,
            rows,
            cwd,
            input_enabled: false,
            reconnect_attempts: 0,
            notice: None,
            last_reconnected: false,
            last_truncated: false,
            resumed: false,
        });
        id
    }

    /// Fixture seam for headless scenes: moves a `Confirm` tab to `Starting` without dialling, so
    /// a scene can feed the events a gateway would send. The app never calls it.
    pub fn fixture_start(&mut self, id: u64) -> Result<(), TabError> {
        let tab = self.tab_mut(id)?;
        if tab.phase != TabPhase::Confirm {
            return Err(TabError::WrongPhase);
        }
        tab.generation += 1;
        tab.phase = TabPhase::Starting;
        Ok(())
    }

    /// Restores a tab from the saved-tabs file: dials again with the saved terminal id, so the
    /// gateway resumes the same shell. Like the original client, it does not wait for Confirm.
    pub fn restore(
        &mut self,
        binding: TerminalBinding,
        cols: u16,
        rows: u16,
        terminal_id: String,
    ) -> (u64, Vec<TabEffect>) {
        let id = self.open(binding, cols, rows, None);
        let tab = self.tab_mut(id).expect("tab was just opened");
        tab.terminal_id = Some(TerminalId(terminal_id));
        tab.resumed = true;
        let options = HostTerminalOptions {
            attach: tab.terminal_id.as_ref().map(|id| id.0.clone()),
            ..fresh_options(tab)
        };
        let effects = start_dial(tab, options);
        (id, effects)
    }

    /// The user confirmed host, profile and start directory: start a new session.
    pub fn confirm(&mut self, id: u64) -> Result<Vec<TabEffect>, TabError> {
        let tab = self.tab_mut(id)?;
        if tab.phase != TabPhase::Confirm && !matches!(tab.phase, TabPhase::Failed(_)) {
            return Err(TabError::WrongPhase);
        }
        let options = fresh_options(tab);
        Ok(start_dial(tab, options))
    }

    /// Explicit user action after `TakenOver`, `NeedsSignIn` or a failure: start again. Reuses
    /// the known terminal id when there is one, so the same shell is reattached.
    pub fn reconnect_now(&mut self, id: u64) -> Result<Vec<TabEffect>, TabError> {
        let tab = self.tab_mut(id)?;
        let allowed = matches!(
            tab.phase,
            TabPhase::TakenOver | TabPhase::NeedsSignIn | TabPhase::Failed(_)
        );
        if !allowed {
            return Err(TabError::WrongPhase);
        }
        tab.reconnect_attempts = 0;
        let options = dial_options(tab);
        Ok(start_dial(tab, options))
    }

    /// Timer fired for `generation`. Ignored unless the tab still waits for that attempt.
    pub fn reconnect_due(&mut self, id: u64, generation: u64) -> Vec<TabEffect> {
        let Some(tab) = self.tab_mut_opt(id) else {
            return Vec::new();
        };
        if tab.generation != generation || !matches!(tab.phase, TabPhase::Reconnecting { .. }) {
            return Vec::new();
        }
        let options = dial_options(tab);
        start_dial(tab, options)
    }

    /// Socket event for `generation`. Older generations are dropped.
    pub fn event(&mut self, id: u64, generation: u64, event: TerminalEvent) -> Vec<TabEffect> {
        let Some(tab) = self.tab_mut_opt(id) else {
            return Vec::new();
        };
        if tab.generation != generation {
            return Vec::new();
        }
        match event {
            TerminalEvent::Meta(meta) => {
                tab.terminal_id = Some(TerminalId(meta.terminal_id));
                tab.resumed = false;
                tab.last_reconnected = meta.reconnected;
                tab.last_truncated = meta.truncated;
                if meta.truncated {
                    tab.notice = Some("Earlier output was trimmed by the gateway.".to_owned());
                }
                tab.input_enabled = false;
                Vec::new()
            }
            TerminalEvent::Replay(bytes) => {
                let mut effects = vec![TabEffect::Replay {
                    tab: id,
                    generation,
                    clear_screen: tab.last_reconnected,
                    bytes,
                }];
                if tab.last_truncated {
                    effects.push(TabEffect::NudgeSize {
                        tab: id,
                        generation,
                        cols: tab.cols,
                        rows: tab.rows,
                    });
                }
                effects
            }
            TerminalEvent::State(TerminalState::Open) => {
                tab.phase = TabPhase::Open;
                tab.input_enabled = true;
                tab.reconnect_attempts = 0;
                Vec::new()
            }
            TerminalEvent::State(TerminalState::Detached) => Vec::new(),
            TerminalEvent::Output(bytes) => vec![TabEffect::Output {
                tab: id,
                generation,
                bytes,
            }],
            TerminalEvent::Exit => {
                tab.notice = Some("The shell exited.".to_owned());
                Vec::new()
            }
            TerminalEvent::Closed(kind) => handle_closed(tab, kind),
            TerminalEvent::Error(error) => handle_error(tab, error),
        }
    }

    /// Forwards user input to the open socket. Refused during replay, while reconnecting, and
    /// in any phase other than `Open`.
    pub fn write(&self, id: u64, bytes: Vec<u8>) -> Result<TabEffect, TabError> {
        let tab = self.tab(id).ok_or(TabError::UnknownTab)?;
        if tab.phase != TabPhase::Open {
            return Err(TabError::WrongPhase);
        }
        Ok(TabEffect::Write {
            tab: id,
            generation: tab.generation,
            bytes: TerminalBytes::new(bytes),
        })
    }

    /// Records a new size. A resize is sent only when it differs and the socket is open.
    pub fn resize(&mut self, id: u64, cols: u16, rows: u16) -> Result<Vec<TabEffect>, TabError> {
        let tab = self.tab_mut(id)?;
        if (tab.cols, tab.rows) == (cols, rows) {
            return Ok(Vec::new());
        }
        tab.cols = cols;
        tab.rows = rows;
        if tab.phase == TabPhase::Open {
            return Ok(vec![TabEffect::Resize {
                tab: id,
                generation: tab.generation,
                cols,
                rows,
            }]);
        }
        Ok(Vec::new())
    }

    /// Closes the tab on the server. A live socket sends the close action; a tab between sockets
    /// runs a one-shot close; a tab that failed to confirm a close may try again.
    pub fn close(&mut self, id: u64) -> Result<Vec<TabEffect>, TabError> {
        let tab = self.tab_mut(id)?;
        match tab.phase {
            TabPhase::Open | TabPhase::Starting => {
                tab.phase = TabPhase::Closing;
                tab.input_enabled = false;
                Ok(vec![TabEffect::Close {
                    tab: id,
                    generation: tab.generation,
                }])
            }
            TabPhase::Reconnecting { .. } | TabPhase::Failed(_) | TabPhase::TakenOver => {
                let Some(terminal_id) = tab.terminal_id.clone() else {
                    tab.phase = TabPhase::Closed(TabEnd::Normal);
                    return Ok(Vec::new());
                };
                // Bump the generation so a pending reconnect timer does nothing.
                tab.generation += 1;
                tab.phase = TabPhase::Closing;
                tab.input_enabled = false;
                let options = HostTerminalOptions {
                    cols: tab.cols,
                    rows: tab.rows,
                    attach: Some(terminal_id.0),
                    close: true,
                    ..HostTerminalOptions::default()
                };
                Ok(vec![TabEffect::CloseDial {
                    tab: id,
                    generation: tab.generation,
                    options,
                }])
            }
            _ => Err(TabError::WrongPhase),
        }
    }

    /// The connection a tab is bound to was removed. The tab becomes unavailable and its socket
    /// must be detached. Other tabs are not touched.
    pub fn connection_removed(&mut self, connection: &str) -> Vec<TabEffect> {
        let mut effects = Vec::new();
        for tab in &mut self.tabs {
            if tab.binding.connection != connection || is_final(&tab.phase) {
                continue;
            }
            effects.push(TabEffect::Detach {
                tab: tab.id,
                generation: tab.generation,
            });
            tab.generation += 1;
            tab.phase = TabPhase::Unavailable(UnavailableReason::ConnectionRemoved);
            tab.input_enabled = false;
        }
        effects
    }

    /// The user switched the active chat connection. Existing tabs keep their binding, so this
    /// changes nothing; it exists so callers can state that explicitly.
    pub fn active_connection_changed(&mut self, _connection: &str) -> Vec<TabEffect> {
        Vec::new()
    }

    /// The app is exiting: detach every live socket. Server sessions stay until retention ends.
    pub fn shutdown(&mut self) -> Vec<TabEffect> {
        let effects = self
            .tabs
            .iter()
            .filter(|tab| !is_final(&tab.phase))
            .map(|tab| TabEffect::Detach {
                tab: tab.id,
                generation: tab.generation,
            })
            .collect();
        self.tabs.clear();
        effects
    }

    /// Drops a tab that can no longer continue: confirmation never started, or the tab ended.
    /// Returns false for live tabs, which must be closed first.
    pub fn remove_final(&mut self, id: u64) -> bool {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        if !(self.tabs[index].phase == TabPhase::Confirm
            || is_final(&self.tabs[index].phase)
            || matches!(
                self.tabs[index].phase,
                TabPhase::Failed(_) | TabPhase::TakenOver | TabPhase::NeedsSignIn
            ))
        {
            return false;
        }
        self.tabs.remove(index);
        true
    }

    fn tab_mut(&mut self, id: u64) -> Result<&mut Tab, TabError> {
        self.tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .ok_or(TabError::UnknownTab)
    }

    fn tab_mut_opt(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }
}

fn is_final(phase: &TabPhase) -> bool {
    matches!(
        phase,
        TabPhase::Closed(_) | TabPhase::Stopped(_) | TabPhase::Expired | TabPhase::Unavailable(_)
    )
}

fn dial_options(tab: &Tab) -> HostTerminalOptions {
    HostTerminalOptions {
        cols: tab.cols,
        rows: tab.rows,
        // A resumed terminal keeps its shell and directory; only new sessions take a cwd.
        cwd: if tab.terminal_id.is_none() {
            tab.cwd.clone()
        } else {
            None
        },
        profile: Some(tab.binding.profile.clone()),
        attach: tab.terminal_id.as_ref().map(|id| id.0.clone()),
        close: false,
    }
}

fn fresh_options(tab: &Tab) -> HostTerminalOptions {
    HostTerminalOptions {
        cols: tab.cols,
        rows: tab.rows,
        cwd: tab.cwd.clone(),
        profile: Some(tab.binding.profile.clone()),
        ..HostTerminalOptions::default()
    }
}

fn start_dial(tab: &mut Tab, options: HostTerminalOptions) -> Vec<TabEffect> {
    tab.generation += 1;
    tab.phase = TabPhase::Starting;
    tab.input_enabled = false;
    vec![TabEffect::Dial {
        tab: tab.id,
        generation: tab.generation,
        options,
    }]
}

fn backoff_ms(attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(16);
    RECONNECT_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(RECONNECT_MAX_MS)
}

/// Transient drop: reconnect with backoff if a terminal id is known and attempts remain.
fn retry_or_fail(tab: &mut Tab, reason: &str) -> Vec<TabEffect> {
    if tab.phase == TabPhase::Closing {
        tab.phase =
            TabPhase::Failed("The host terminal did not confirm that it closed.".to_owned());
        return Vec::new();
    }
    if tab.terminal_id.is_none() {
        tab.phase = TabPhase::Failed(reason.to_owned());
        return Vec::new();
    }
    let attempt = tab.reconnect_attempts + 1;
    if attempt > MAX_RECONNECT_ATTEMPTS {
        tab.phase = TabPhase::Failed("Could not reconnect to the host terminal.".to_owned());
        return Vec::new();
    }
    tab.reconnect_attempts = attempt;
    tab.generation += 1;
    tab.phase = TabPhase::Reconnecting { attempt };
    tab.input_enabled = false;
    vec![TabEffect::ScheduleReconnect {
        tab: tab.id,
        generation: tab.generation,
        delay_ms: backoff_ms(attempt),
    }]
}

fn handle_closed(tab: &mut Tab, kind: TerminalClose) -> Vec<TabEffect> {
    tab.input_enabled = false;
    match kind {
        TerminalClose::Normal => {
            tab.phase = TabPhase::Closed(TabEnd::Normal);
            Vec::new()
        }
        TerminalClose::Detached => {
            tab.phase = TabPhase::Closed(TabEnd::Detached);
            Vec::new()
        }
        TerminalClose::ProcessExited => {
            tab.notice = Some("The shell exited.".to_owned());
            tab.phase = TabPhase::Closed(TabEnd::ProcessExited);
            Vec::new()
        }
        TerminalClose::Unauthorized => {
            tab.phase = TabPhase::NeedsSignIn;
            Vec::new()
        }
        TerminalClose::Forbidden => {
            tab.phase = TabPhase::Stopped(StopReason::Forbidden);
            Vec::new()
        }
        TerminalClose::Disabled => {
            tab.phase = TabPhase::Stopped(StopReason::Disabled);
            Vec::new()
        }
        TerminalClose::PeerNotAllowed => {
            tab.phase = TabPhase::Stopped(StopReason::PeerNotAllowed);
            Vec::new()
        }
        TerminalClose::CapacityFull => {
            tab.phase = TabPhase::Stopped(StopReason::CapacityFull);
            Vec::new()
        }
        // Another view took the session: never fight for it automatically.
        TerminalClose::TakenOver => {
            tab.phase = TabPhase::TakenOver;
            Vec::new()
        }
        TerminalClose::ExpiredOrRemoved => {
            if tab.resumed {
                // The saved shell is gone: start a new one, as the original client does.
                tab.resumed = false;
                tab.terminal_id = None;
                tab.notice = Some("The saved shell expired; started a new one.".to_owned());
                let options = fresh_options(tab);
                return start_dial(tab, options);
            }
            tab.phase = TabPhase::Expired;
            Vec::new()
        }
        TerminalClose::ViewerStopped => retry_or_fail(tab, "The host terminal stopped."),
        TerminalClose::StartFailed => retry_or_fail(tab, "The host terminal could not start."),
        TerminalClose::Dropped => retry_or_fail(tab, "The host terminal connection was lost."),
        TerminalClose::Other(_) => {
            tab.phase = TabPhase::Failed("The host terminal closed unexpectedly.".to_owned());
            Vec::new()
        }
    }
}

fn handle_error(tab: &mut Tab, error: HostTerminalSessionError) -> Vec<TabEffect> {
    tab.input_enabled = false;
    match error {
        HostTerminalSessionError::Transport => {
            retry_or_fail(tab, "The host terminal connection was lost.")
        }
        other => {
            tab.phase = TabPhase::Failed(other.to_string());
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: &str, reconnected: bool, truncated: bool) -> TerminalEvent {
        let json = format!(
            "{{\"terminalId\":\"{id}\",\"reconnected\":{reconnected},\"truncated\":{truncated}}}"
        );
        TerminalEvent::Meta(serde_json::from_str(&json).expect("meta fixture"))
    }

    fn binding() -> TerminalBinding {
        TerminalBinding {
            connection: "remote-a".to_owned(),
            profile: "default".to_owned(),
        }
    }

    /// Opens and confirms a tab, then brings it to `Open` with the given generation.
    fn open_tab(tabs: &mut TerminalTabs) -> (u64, u64) {
        let id = tabs.open(binding(), 80, 24, Some("/work".to_owned()));
        let effects = tabs.confirm(id).expect("confirm");
        let generation = match &effects[0] {
            TabEffect::Dial { generation, .. } => *generation,
            other => panic!("expected Dial, got {other:?}"),
        };
        tabs.event(id, generation, meta("t-1", false, false));
        tabs.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(Vec::new())),
        );
        tabs.event(id, generation, TerminalEvent::State(TerminalState::Open));
        (id, generation)
    }

    #[test]
    fn a_new_tab_waits_for_confirmation_and_dials_only_once_confirmed() {
        let mut tabs = TerminalTabs::new();
        let id = tabs.open(binding(), 80, 24, Some("/work".to_owned()));
        assert_eq!(tabs.tab(id).unwrap().phase(), &TabPhase::Confirm);
        assert_eq!(tabs.write(id, b"x".to_vec()), Err(TabError::WrongPhase));

        let effects = tabs.confirm(id).expect("confirm");
        assert_eq!(effects.len(), 1);
        match &effects[0] {
            TabEffect::Dial { options, .. } => {
                assert_eq!(options.profile.as_deref(), Some("default"));
                assert_eq!(options.cwd.as_deref(), Some("/work"));
                assert!(options.attach.is_none());
                assert!(!options.close);
            }
            other => panic!("expected Dial, got {other:?}"),
        }
        assert_eq!(tabs.tab(id).unwrap().phase(), &TabPhase::Starting);
        assert!(matches!(tabs.confirm(id), Err(TabError::WrongPhase)));
    }

    #[test]
    fn input_is_accepted_only_after_replay_opens_the_socket() {
        let mut tabs = TerminalTabs::new();
        let id = tabs.open(binding(), 80, 24, None);
        let generation = match &tabs.confirm(id).unwrap()[0] {
            TabEffect::Dial { generation, .. } => *generation,
            _ => unreachable!(),
        };
        tabs.event(id, generation, meta("t-1", false, false));
        tabs.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(b"old".to_vec())),
        );
        assert_eq!(tabs.write(id, b"x".to_vec()), Err(TabError::WrongPhase));
        tabs.event(id, generation, TerminalEvent::State(TerminalState::Open));
        assert!(matches!(
            tabs.write(id, b"ls\n".to_vec()),
            Ok(TabEffect::Write { .. })
        ));
    }

    #[test]
    fn events_from_an_older_generation_never_change_the_tab() {
        let mut tabs = TerminalTabs::new();
        let (id, old) = open_tab(&mut tabs);
        // A drop starts a new attempt; the old socket's late events must not affect it.
        let scheduled = tabs.event(id, old, TerminalEvent::Closed(TerminalClose::Dropped));
        let reconnect_gen = match scheduled[0] {
            TabEffect::ScheduleReconnect { generation, .. } => generation,
            _ => unreachable!(),
        };
        let dial = tabs.reconnect_due(id, reconnect_gen);
        let new_gen = match dial[0] {
            TabEffect::Dial { generation, .. } => generation,
            _ => unreachable!(),
        };
        assert_ne!(old, new_gen);

        assert!(
            tabs.event(
                id,
                old,
                TerminalEvent::Output(TerminalBytes::new(b"late".to_vec()))
            )
            .is_empty()
        );
        assert!(
            tabs.event(id, old, TerminalEvent::Closed(TerminalClose::Normal))
                .is_empty()
        );
        assert!(
            tabs.event(
                id,
                old,
                TerminalEvent::Error(HostTerminalSessionError::Transport)
            )
            .is_empty()
        );
        assert_eq!(tabs.tab(id).unwrap().phase(), &TabPhase::Starting);
    }

    #[test]
    fn a_transient_drop_reconnects_with_backoff_and_attaches_the_same_terminal() {
        let mut tabs = TerminalTabs::new();
        let (id, gen0) = open_tab(&mut tabs);
        let effects = tabs.event(id, gen0, TerminalEvent::Closed(TerminalClose::Dropped));
        let (gen1, delay) = match effects[0] {
            TabEffect::ScheduleReconnect {
                generation,
                delay_ms,
                ..
            } => (generation, delay_ms),
            ref other => panic!("expected ScheduleReconnect, got {other:?}"),
        };
        assert_eq!(delay, RECONNECT_BASE_MS);
        assert_eq!(
            tabs.tab(id).unwrap().phase(),
            &TabPhase::Reconnecting { attempt: 1 }
        );

        let dial = tabs.reconnect_due(id, gen1);
        match &dial[0] {
            TabEffect::Dial { options, .. } => {
                assert_eq!(options.attach.as_deref(), Some("t-1"));
                assert!(options.cwd.is_none(), "a resumed session takes no cwd");
            }
            other => panic!("expected Dial, got {other:?}"),
        }
        // A duplicate timer for the same attempt starts nothing (no parallel dials).
        assert!(tabs.reconnect_due(id, gen1).is_empty());
    }

    #[test]
    fn a_stale_reconnect_timer_after_close_does_nothing() {
        let mut tabs = TerminalTabs::new();
        let (id, gen0) = open_tab(&mut tabs);
        let effects = tabs.event(id, gen0, TerminalEvent::Closed(TerminalClose::Dropped));
        let stale = match effects[0] {
            TabEffect::ScheduleReconnect { generation, .. } => generation,
            _ => unreachable!(),
        };
        let close = tabs.close(id).expect("close while reconnecting");
        assert!(matches!(close[0], TabEffect::CloseDial { .. }));
        assert!(tabs.reconnect_due(id, stale).is_empty());
    }

    #[test]
    fn reconnect_gives_up_after_the_limit_with_a_message() {
        let mut tabs = TerminalTabs::new();
        let (id, mut generation) = open_tab(&mut tabs);
        for attempt in 1..=MAX_RECONNECT_ATTEMPTS {
            let effects = tabs.event(
                id,
                generation,
                TerminalEvent::Closed(TerminalClose::Dropped),
            );
            generation = match effects[0] {
                TabEffect::ScheduleReconnect {
                    generation,
                    delay_ms,
                    ..
                } => {
                    assert_eq!(delay_ms, backoff_ms(attempt));
                    generation
                }
                _ => panic!("expected a retry for attempt {attempt}"),
            };
            let dial = tabs.reconnect_due(id, generation);
            generation = match dial[0] {
                TabEffect::Dial { generation, .. } => generation,
                _ => unreachable!(),
            };
            // The attempt connects and then drops again before opening.
            tabs.event(id, generation, meta("t-1", true, false));
        }
        let effects = tabs.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::Dropped),
        );
        assert!(effects.is_empty());
        assert!(matches!(tabs.tab(id).unwrap().phase(), TabPhase::Failed(_)));
    }

    #[test]
    fn backoff_doubles_and_is_capped() {
        assert_eq!(backoff_ms(1), 500);
        assert_eq!(backoff_ms(2), 1000);
        assert_eq!(backoff_ms(3), 2000);
        assert_eq!(backoff_ms(20), RECONNECT_MAX_MS);
    }

    #[test]
    fn close_codes_that_must_not_retry_stop_the_tab_with_the_right_phase() {
        let cases = [
            (TerminalClose::Unauthorized, TabPhase::NeedsSignIn),
            (
                TerminalClose::Forbidden,
                TabPhase::Stopped(StopReason::Forbidden),
            ),
            (
                TerminalClose::Disabled,
                TabPhase::Stopped(StopReason::Disabled),
            ),
            (
                TerminalClose::PeerNotAllowed,
                TabPhase::Stopped(StopReason::PeerNotAllowed),
            ),
            (TerminalClose::TakenOver, TabPhase::TakenOver),
            (TerminalClose::ExpiredOrRemoved, TabPhase::Expired),
            (
                TerminalClose::CapacityFull,
                TabPhase::Stopped(StopReason::CapacityFull),
            ),
            (
                TerminalClose::ProcessExited,
                TabPhase::Closed(TabEnd::ProcessExited),
            ),
        ];
        for (kind, expected) in cases {
            let mut tabs = TerminalTabs::new();
            let (id, generation) = open_tab(&mut tabs);
            let effects = tabs.event(id, generation, TerminalEvent::Closed(kind));
            assert!(effects.is_empty(), "{kind:?} must not schedule a retry");
            assert_eq!(tabs.tab(id).unwrap().phase(), &expected, "{kind:?}");
        }
    }

    #[test]
    fn viewer_stopped_and_start_failed_retry_only_with_a_known_terminal() {
        let mut tabs = TerminalTabs::new();
        let id = tabs.open(binding(), 80, 24, None);
        let generation = match &tabs.confirm(id).unwrap()[0] {
            TabEffect::Dial { generation, .. } => *generation,
            _ => unreachable!(),
        };
        let effects = tabs.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::StartFailed),
        );
        assert!(effects.is_empty(), "no terminal id: nothing to reattach");
        assert!(matches!(tabs.tab(id).unwrap().phase(), TabPhase::Failed(_)));

        let (id, generation) = open_tab(&mut tabs);
        let effects = tabs.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::ViewerStopped),
        );
        assert!(matches!(effects[0], TabEffect::ScheduleReconnect { .. }));
    }

    #[test]
    fn taken_over_waits_for_an_explicit_reattach_that_reuses_the_terminal() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        tabs.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::TakenOver),
        );
        assert_eq!(tabs.tab(id).unwrap().phase(), &TabPhase::TakenOver);
        let effects = tabs.reconnect_now(id).expect("reattach by the user");
        match &effects[0] {
            TabEffect::Dial { options, .. } => assert_eq!(options.attach.as_deref(), Some("t-1")),
            other => panic!("expected Dial, got {other:?}"),
        }
    }

    #[test]
    fn close_sends_the_action_on_a_live_socket_and_completes_only_when_confirmed() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        assert_eq!(
            tabs.close(id).unwrap(),
            vec![TabEffect::Close {
                tab: id,
                generation
            }]
        );
        tabs.event(id, generation, TerminalEvent::Closed(TerminalClose::Normal));
        assert_eq!(
            tabs.tab(id).unwrap().phase(),
            &TabPhase::Closed(TabEnd::Normal)
        );
    }

    #[test]
    fn a_close_that_is_not_confirmed_fails_and_can_be_retried() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        tabs.close(id).unwrap();
        tabs.event(
            id,
            generation,
            TerminalEvent::Error(HostTerminalSessionError::CloseNotConfirmed),
        );
        assert!(
            matches!(tabs.tab(id).unwrap().phase(), TabPhase::Failed(message) if message.contains("confirm"))
        );
        assert!(
            matches!(tabs.close(id), Ok(effects) if matches!(effects[0], TabEffect::CloseDial { .. }))
        );
    }

    #[test]
    fn a_removed_connection_makes_its_tabs_unavailable_and_never_moves_them() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        let other = tabs.open(
            TerminalBinding {
                connection: "other".to_owned(),
                profile: "default".to_owned(),
            },
            80,
            24,
            None,
        );

        // Changing the active chat connection does not move the live tab.
        assert!(tabs.active_connection_changed("other").is_empty());
        assert_eq!(tabs.tab(id).unwrap().binding().connection, "remote-a");

        let effects = tabs.connection_removed("remote-a");
        assert_eq!(
            effects,
            vec![TabEffect::Detach {
                tab: id,
                generation
            }]
        );
        assert_eq!(
            tabs.tab(id).unwrap().phase(),
            &TabPhase::Unavailable(UnavailableReason::ConnectionRemoved)
        );
        // The other connection's tab is untouched.
        assert_eq!(tabs.tab(other).unwrap().phase(), &TabPhase::Confirm);
    }

    #[test]
    fn resize_is_sent_only_on_a_real_change_and_only_on_an_open_socket() {
        let mut tabs = TerminalTabs::new();
        let (id, _) = open_tab(&mut tabs);
        assert!(tabs.resize(id, 80, 24).unwrap().is_empty());
        assert!(matches!(
            tabs.resize(id, 100, 30).unwrap().as_slice(),
            [TabEffect::Resize {
                cols: 100,
                rows: 30,
                ..
            }]
        ));

        let pending = tabs.open(binding(), 80, 24, None);
        assert!(tabs.resize(pending, 120, 40).unwrap().is_empty());
        assert_eq!(tabs.tab(pending).unwrap().size(), (120, 40));
    }

    #[test]
    fn a_truncated_resume_warns_and_nudges_the_size_to_redraw() {
        let mut tabs = TerminalTabs::new();
        let id = tabs.open(binding(), 80, 24, None);
        let generation = match &tabs.confirm(id).unwrap()[0] {
            TabEffect::Dial { generation, .. } => *generation,
            _ => unreachable!(),
        };
        tabs.event(id, generation, meta("t-1", true, true));
        let effects = tabs.event(
            id,
            generation,
            TerminalEvent::Replay(TerminalBytes::new(b"h".to_vec())),
        );
        assert!(matches!(
            effects[0],
            TabEffect::Replay {
                clear_screen: true,
                ..
            }
        ));
        assert!(matches!(
            effects[1],
            TabEffect::NudgeSize {
                cols: 80,
                rows: 24,
                ..
            }
        ));
        assert!(tabs.tab(id).unwrap().notice().unwrap().contains("trimmed"));
    }

    #[test]
    fn a_process_exit_is_reported_without_reconnecting() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        assert!(tabs.event(id, generation, TerminalEvent::Exit).is_empty());
        assert!(
            tabs.event(
                id,
                generation,
                TerminalEvent::Closed(TerminalClose::ProcessExited)
            )
            .is_empty()
        );
        assert_eq!(
            tabs.tab(id).unwrap().phase(),
            &TabPhase::Closed(TabEnd::ProcessExited)
        );
        assert_eq!(tabs.tab(id).unwrap().notice(), Some("The shell exited."));
    }

    #[test]
    fn remove_final_drops_only_tabs_that_cannot_continue() {
        let mut tabs = TerminalTabs::new();
        let (live, _) = open_tab(&mut tabs);
        assert!(!tabs.remove_final(live), "a live tab must be closed first");
        let waiting = tabs.open(binding(), 80, 24, None);
        assert!(tabs.remove_final(waiting));
        assert!(tabs.tab(waiting).is_none());
        let (ended, generation) = open_tab(&mut tabs);
        tabs.event(
            ended,
            generation,
            TerminalEvent::Closed(TerminalClose::Normal),
        );
        assert!(tabs.remove_final(ended));
    }

    #[test]
    fn shutdown_detaches_live_tabs_and_keeps_nothing() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        let effects = tabs.shutdown();
        assert_eq!(
            effects,
            vec![TabEffect::Detach {
                tab: id,
                generation
            }]
        );
        assert!(tabs.tabs().is_empty());
    }

    #[test]
    fn debug_output_never_shows_the_terminal_id_or_output() {
        let mut tabs = TerminalTabs::new();
        let (id, generation) = open_tab(&mut tabs);
        tabs.event(
            id,
            generation,
            TerminalEvent::Output(TerminalBytes::new(b"secret-output".to_vec())),
        );
        let debug = format!("{:?}", tabs.tab(id).unwrap());
        assert!(!debug.contains("t-1"), "{debug}");
        assert!(!debug.contains("secret-output"), "{debug}");
        assert!(debug.contains("<set>"));
    }

    #[test]
    fn a_restored_tab_dials_with_the_saved_terminal_id_without_confirmation() {
        let mut tabs = TerminalTabs::new();
        let (id, effects) = tabs.restore(binding(), 80, 24, "term-7".to_owned());
        match effects.as_slice() {
            [TabEffect::Dial { options, .. }] => {
                assert_eq!(options.attach.as_deref(), Some("term-7"));
            }
            other => panic!("expected one Dial, got {other:?}"),
        }
        let tab = tabs.tab(id).expect("tab");
        assert_eq!(tab.phase(), &TabPhase::Starting);
        assert!(tab.is_live_for_save());
        assert_eq!(tab.saved_terminal_id(), Some("term-7"));
    }

    #[test]
    fn an_expired_saved_shell_starts_a_new_one_once_then_stops() {
        let mut tabs = TerminalTabs::new();
        let (id, effects) = tabs.restore(binding(), 80, 24, "old-shell".to_owned());
        let TabEffect::Dial { generation, .. } = effects[0] else {
            panic!("dial expected")
        };
        let effects = tabs.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::ExpiredOrRemoved),
        );
        let [
            TabEffect::Dial {
                options,
                generation,
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("a fresh dial expected, got {effects:?}")
        };
        assert_eq!(options.attach, None, "the fresh shell does not reattach");
        let tab = tabs.tab(id).expect("tab");
        assert_eq!(tab.saved_terminal_id(), None);
        assert!(tab.notice().unwrap_or_default().contains("expired"));

        // The fresh start also expiring is a real end: no loop.
        let effects = tabs.event(
            id,
            *generation,
            TerminalEvent::Closed(TerminalClose::ExpiredOrRemoved),
        );
        assert!(effects.is_empty());
        assert_eq!(tabs.tab(id).expect("tab").phase(), &TabPhase::Expired);
    }

    #[test]
    fn a_reattached_session_clears_the_resume_fallback() {
        let mut tabs = TerminalTabs::new();
        let (id, effects) = tabs.restore(binding(), 80, 24, "term-9".to_owned());
        let TabEffect::Dial { generation, .. } = effects[0] else {
            panic!("dial expected")
        };
        tabs.event(id, generation, meta("term-9", true, false));
        let effects = tabs.event(
            id,
            generation,
            TerminalEvent::Closed(TerminalClose::ExpiredOrRemoved),
        );
        assert!(effects.is_empty(), "after a live reattach, expiry is final");
        assert_eq!(tabs.tab(id).expect("tab").phase(), &TabPhase::Expired);
    }
}
