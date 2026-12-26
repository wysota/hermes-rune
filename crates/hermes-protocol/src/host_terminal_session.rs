//! One gateway host terminal session over `WS /api/host-terminal`: metadata, replay, output,
//! input, resize, detach and close.
//!
//! Each session owns one thread with a current-thread Tokio runtime. The UI thread only sends
//! commands and drains events, so it never blocks on the network. Ticket minting (blocking HTTP)
//! runs on the blocking pool. Output is delivered as raw bytes: the emulator (HER-303) decodes
//! UTF-8 and ANSI, so frame boundaries carry no meaning here.
//!
//! Reconnect, backoff and the UI state machine are separate tasks (HER-302). This module makes
//! one dial per socket and one dedicated dial for the close action.

use std::fmt;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError as StdTrySendError, sync_channel};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{Receiver as CommandReceiver, Sender as CommandSender, channel};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};

use crate::error::ProtocolError;
use crate::host_terminal::{HostTerminalDial, HostTerminalOptions};

/// Prefix of the one text frame that carries terminal metadata (`\0HERMES_TERMINAL_META:{json}`).
pub const TERMINAL_META_PREFIX: &str = "\0HERMES_TERMINAL_META:";
/// Largest WebSocket message accepted from the gateway.
pub const MAX_FRAME_BYTES: usize = 1 << 20;
/// Largest single input write; larger input must be split by the caller.
pub const MAX_INPUT_BYTES: usize = 64 << 10;
const COMMAND_QUEUE: usize = 256;
const EVENT_QUEUE: usize = 4096;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a close action may wait for `{closed: true}` and the normal close before failing.
pub const CLOSE_ACK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TERMINAL_ID_LEN: usize = 256;
const MAX_DIMENSION: u16 = 1000;

/// Safe, stable session errors. `Display` never includes terminal ids, tickets or frame content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostTerminalSessionError {
    #[error("The host terminal sent an unexpected frame: {0}.")]
    Protocol(&'static str),
    #[error("The host terminal connection was lost.")]
    Transport,
    #[error("Could not open the host terminal: {0}")]
    Dial(String),
    #[error("The host terminal did not confirm that it closed.")]
    CloseNotConfirmed,
    #[error("The host terminal is busy; try again.")]
    Busy,
    #[error("Host terminal output backed up because the view stopped reading.")]
    Overflow,
    #[error("Host terminal request is invalid: {0}.")]
    Config(&'static str),
    #[error("The host terminal session has ended.")]
    Ended,
}

/// Terminal metadata from the first text frame. `Debug` hides the terminal id and paths.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalMeta {
    pub terminal_id: String,
    #[serde(default)]
    pub shell: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub reconnected: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub retention_seconds: Option<u64>,
}

impl fmt::Debug for TerminalMeta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalMeta")
            .field("terminal_id", &"<set>")
            .field("shell", &self.shell.as_ref().map(|_| "<set>"))
            .field("cwd", &self.cwd.as_ref().map(|_| "<set>"))
            .field("reconnected", &self.reconnected)
            .field("truncated", &self.truncated)
            .field("retention_seconds", &self.retention_seconds)
            .finish()
    }
}

/// Bytes from the terminal. `Debug` reports only the length, never the content.
#[derive(Clone, PartialEq, Eq)]
pub struct TerminalBytes(Vec<u8>);

impl TerminalBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl fmt::Debug for TerminalBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0.len())
    }
}

/// Why the socket closed. Classified from the close code (and, only for 4410, its reason).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalClose {
    /// Normal close (1000), including the end of a close action.
    Normal,
    /// This client detached on purpose; the server keeps the session for retention.
    Detached,
    /// 4401: sign-in expired or the ticket is missing.
    Unauthorized,
    /// 4403: policy, identity or profile refused.
    Forbidden,
    /// 4404: embedded chat or host terminal is turned off.
    Disabled,
    /// 4408: peer not allowed.
    PeerNotAllowed,
    /// 4409: another view took the session over. Do not fight for it automatically.
    TakenOver,
    /// 4410 with reason `Process exited`: the shell ended by itself.
    ProcessExited,
    /// 4410 with any other reason: the session or profile expired or was removed.
    ExpiredOrRemoved,
    /// 1013: session limit reached for this identity.
    CapacityFull,
    /// 1001: this viewer stopped reading; it can come back.
    ViewerStopped,
    /// 1011: the shell could not start (no PTY).
    StartFailed,
    /// The connection dropped without a close frame.
    Dropped,
    /// Any other close code.
    Other(u16),
}

/// Maps a close code and reason to a session outcome. No guessing from free text beyond the
/// `Process exited` reason for 4410.
pub fn classify_close(code: u16, reason: &str) -> TerminalClose {
    match code {
        1000 => TerminalClose::Normal,
        1001 => TerminalClose::ViewerStopped,
        1011 => TerminalClose::StartFailed,
        1013 => TerminalClose::CapacityFull,
        4401 => TerminalClose::Unauthorized,
        4403 => TerminalClose::Forbidden,
        4404 => TerminalClose::Disabled,
        4408 => TerminalClose::PeerNotAllowed,
        4409 => TerminalClose::TakenOver,
        4410 if reason.trim() == "Process exited" => TerminalClose::ProcessExited,
        4410 => TerminalClose::ExpiredOrRemoved,
        other => TerminalClose::Other(other),
    }
}

/// Events for the UI. Ordering: `Meta`, `Replay`, `State(Open)`, then `Output` and the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    Meta(TerminalMeta),
    /// Snapshot of the history after metadata (may be empty).
    Replay(TerminalBytes),
    Output(TerminalBytes),
    State(TerminalState),
    /// The shell process ended by itself; `Closed(ProcessExited)` follows.
    Exit,
    Closed(TerminalClose),
    Error(HostTerminalSessionError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalState {
    /// Replay finished; input is accepted.
    Open,
    Detached,
}

/// Parses the metadata frame. Types are checked by serde; the id must be a safe, non-empty string.
pub fn parse_meta(text: &str) -> Result<TerminalMeta, HostTerminalSessionError> {
    let body =
        text.strip_prefix(TERMINAL_META_PREFIX)
            .ok_or(HostTerminalSessionError::Protocol(
                "the first frame is not terminal metadata",
            ))?;
    let meta: TerminalMeta = serde_json::from_str(body)
        .map_err(|_| HostTerminalSessionError::Protocol("terminal metadata is malformed"))?;
    validate_terminal_id(&meta.terminal_id)?;
    Ok(meta)
}

fn validate_terminal_id(id: &str) -> Result<(), HostTerminalSessionError> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_TERMINAL_ID_LEN
        || trimmed.chars().any(char::is_control)
    {
        return Err(HostTerminalSessionError::Protocol(
            "terminal id is unusable",
        ));
    }
    Ok(())
}

/// Returns the terminal id when `text` is the close acknowledgement `{terminalId, closed: true}`.
pub fn parse_close_ack(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if !value.get("closed")?.as_bool()? {
        return None;
    }
    value.get("terminalId")?.as_str().map(str::to_owned)
}

/// The text frame that resizes the remote PTY: `\x1b[RESIZE:<cols>;<rows>]`.
pub fn resize_frame(cols: u16, rows: u16) -> Result<String, HostTerminalSessionError> {
    if cols == 0 || rows == 0 || cols > MAX_DIMENSION || rows > MAX_DIMENSION {
        return Err(HostTerminalSessionError::Config(
            "terminal size is out of range",
        ));
    }
    Ok(format!("\x1b[RESIZE:{cols};{rows}]"))
}

#[derive(Debug)]
enum Command {
    Write(Vec<u8>),
    Resize(u16, u16),
    Close,
    Detach,
}

/// Collapses consecutive resizes to the last one, so a burst of layout changes sends one frame.
fn coalesce(commands: Vec<Command>) -> Vec<Command> {
    let mut out: Vec<Command> = Vec::with_capacity(commands.len());
    for command in commands {
        if let Command::Resize(cols, rows) = &command
            && let Some(Command::Resize(last_cols, last_rows)) = out.last_mut()
        {
            *last_cols = *cols;
            *last_rows = *rows;
            continue;
        }
        out.push(command);
    }
    out
}

/// Handle for one host terminal session. Dropping it detaches the server-side session (the
/// gateway keeps it until retention ends). Closing it through [`HostTerminalSession::close`]
/// ends the session on the server.
pub struct HostTerminalSession {
    commands: CommandSender<Command>,
    events: Option<Receiver<TerminalEvent>>,
}

impl HostTerminalSession {
    /// Starts a session with `options` (use `attach` to resume a known terminal). `dial` mints one
    /// ticket per call, for example `|opts| route.host_terminal_dial(opts)`. It runs on the
    /// blocking pool, never on the UI thread.
    pub fn start<D>(options: HostTerminalOptions, dial: D) -> Result<Self, HostTerminalSessionError>
    where
        D: FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> + Send + 'static,
    {
        options
            .validate()
            .map_err(|error| HostTerminalSessionError::Config(config_message(&error)))?;
        let (command_tx, command_rx) = channel(COMMAND_QUEUE);
        let (event_tx, event_rx) = sync_channel(EVENT_QUEUE);
        std::thread::Builder::new()
            .name("hermes-host-terminal".to_owned())
            .spawn(move || run_thread(options, dial, command_rx, event_tx))
            .map_err(|_| HostTerminalSessionError::Transport)?;
        Ok(Self {
            commands: command_tx,
            events: Some(event_rx),
        })
    }

    /// Hands the event receiver to the caller (once), for example a pump thread that forwards
    /// events to the UI. The channel disconnects when the session ends.
    pub fn take_events(&mut self) -> Option<Receiver<TerminalEvent>> {
        self.events.take()
    }

    /// Borrowed event receiver, if it has not been taken.
    pub fn events(&self) -> Option<&Receiver<TerminalEvent>> {
        self.events.as_ref()
    }

    /// Sends user input unchanged. Empty writes are ignored; oversized writes are refused.
    pub fn write(&self, bytes: Vec<u8>) -> Result<(), HostTerminalSessionError> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(HostTerminalSessionError::Config("input is too large"));
        }
        self.send(Command::Write(bytes))
    }

    /// Requests a resize. Bursts are coalesced to the last size.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), HostTerminalSessionError> {
        resize_frame(cols, rows)?;
        self.send(Command::Resize(cols, rows))
    }

    /// Asks the server to close the terminal (`action=close`). Success is reported only as
    /// `Closed(Normal)` after the acknowledgement and normal close; otherwise `Error` follows.
    pub fn close(&self) -> Result<(), HostTerminalSessionError> {
        self.send(Command::Close)
    }

    /// Detaches this viewer and keeps the server session alive.
    pub fn detach(&self) -> Result<(), HostTerminalSessionError> {
        self.send(Command::Detach)
    }

    fn send(&self, command: Command) -> Result<(), HostTerminalSessionError> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => HostTerminalSessionError::Busy,
                TrySendError::Closed(_) => HostTerminalSessionError::Ended,
            })
    }
}

/// One-shot close of an attached host terminal, for a tab that is between sockets. Blocking:
/// call it off the UI thread. Success means `{closed: true}` and the normal close (1000).
pub fn close_host_terminal<D>(
    dial: D,
    options: HostTerminalOptions,
) -> Result<(), HostTerminalSessionError>
where
    D: FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> + Send + 'static,
{
    if !options.close {
        return Err(HostTerminalSessionError::Config(
            "the close action is required",
        ));
    }
    let terminal_id = options
        .attach
        .clone()
        .ok_or(HostTerminalSessionError::Config(
            "closing needs a terminal id",
        ))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| HostTerminalSessionError::Transport)?;
    runtime.block_on(async move {
        let mut slot = Some(dial);
        let description = dial_once(&mut slot, options).await?;
        let socket = connect(&description).await?;
        match tokio::time::timeout(CLOSE_ACK_TIMEOUT, await_close_ack(socket, &terminal_id)).await {
            Ok(result) => result,
            Err(_) => Err(HostTerminalSessionError::CloseNotConfirmed),
        }
    })
}

fn config_message(error: &crate::host_terminal::HostTerminalError) -> &'static str {
    match error {
        crate::host_terminal::HostTerminalError::Config(message) => message,
        _ => "options are not valid",
    }
}

fn run_thread<D>(
    options: HostTerminalOptions,
    dial: D,
    commands: CommandReceiver<Command>,
    events: SyncSender<TerminalEvent>,
) where
    D: FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> + Send + 'static,
{
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            let _ = events.try_send(TerminalEvent::Error(HostTerminalSessionError::Transport));
            return;
        }
    };
    runtime.block_on(run(options, Some(dial), commands, events));
}

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

enum End {
    Detached,
    CloseRequested(String),
    Server(TerminalClose),
    Failed(HostTerminalSessionError),
}

struct Run {
    events: SyncSender<TerminalEvent>,
    commands: CommandReceiver<Command>,
    meta: Option<TerminalMeta>,
    cols: u16,
    rows: u16,
    expected_id: Option<String>,
}

impl Run {
    /// Returns false when the UI no longer keeps up (or is gone); the caller then ends the session.
    fn emit(&self, event: TerminalEvent) -> bool {
        match self.events.try_send(event) {
            Ok(()) => true,
            Err(StdTrySendError::Full(_) | StdTrySendError::Disconnected(_)) => false,
        }
    }

    async fn socket_loop(&mut self, socket: Socket) -> End {
        let (mut sink, mut stream) = socket.split();
        let mut replayed = false;
        loop {
            tokio::select! {
                command = self.commands.recv() => {
                    let Some(first) = command else {
                        let _ = sink.send(Message::Close(None)).await;
                        return End::Detached;
                    };
                    let mut batch = vec![first];
                    while let Ok(next) = self.commands.try_recv() {
                        batch.push(next);
                    }
                    for command in coalesce(batch) {
                        match command {
                            Command::Write(bytes) => {
                                if sink.send(Message::Binary(bytes.into())).await.is_err() {
                                    return End::Failed(HostTerminalSessionError::Transport);
                                }
                            }
                            Command::Resize(cols, rows) => {
                                let frame = match resize_frame(cols, rows) {
                                    Ok(frame) => frame,
                                    Err(error) => return End::Failed(error),
                                };
                                self.cols = cols;
                                self.rows = rows;
                                if sink.send(Message::Text(frame.into())).await.is_err() {
                                    return End::Failed(HostTerminalSessionError::Transport);
                                }
                            }
                            Command::Close => {
                                return match self.meta.as_ref() {
                                    Some(meta) => End::CloseRequested(meta.terminal_id.clone()),
                                    None => {
                                        let _ = sink.send(Message::Close(None)).await;
                                        End::Detached
                                    }
                                };
                            }
                            Command::Detach => {
                                let _ = sink.send(Message::Close(None)).await;
                                return End::Detached;
                            }
                        }
                    }
                }
                frame = stream.next() => {
                    match frame {
                        Some(Ok(Message::Text(text))) => {
                            let text = text.as_str();
                            if self.meta.is_none() {
                                let meta = match parse_meta(text) {
                                    Ok(meta) => meta,
                                    Err(error) => return End::Failed(error),
                                };
                                if let Some(expected) = &self.expected_id
                                    && expected.trim() != meta.terminal_id
                                {
                                    return End::Failed(HostTerminalSessionError::Protocol(
                                        "the resumed terminal id changed",
                                    ));
                                }
                                if !self.emit(TerminalEvent::Meta(meta.clone())) {
                                    return End::Failed(HostTerminalSessionError::Overflow);
                                }
                                self.meta = Some(meta);
                            } else if text.starts_with(TERMINAL_META_PREFIX) {
                                return End::Failed(HostTerminalSessionError::Protocol(
                                    "metadata was repeated",
                                ));
                            } else if !replayed {
                                return End::Failed(HostTerminalSessionError::Protocol(
                                    "text arrived before the replay",
                                ));
                            } else if !self.emit(TerminalEvent::Output(TerminalBytes(
                                text.as_bytes().to_vec(),
                            ))) {
                                return End::Failed(HostTerminalSessionError::Overflow);
                            }
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if self.meta.is_none() {
                                return End::Failed(HostTerminalSessionError::Protocol(
                                    "output arrived before the metadata",
                                ));
                            }
                            if !replayed {
                                replayed = true;
                                let ok = self.emit(TerminalEvent::Replay(TerminalBytes(
                                    bytes.to_vec(),
                                ))) && self.emit(TerminalEvent::State(TerminalState::Open));
                                if !ok {
                                    return End::Failed(HostTerminalSessionError::Overflow);
                                }
                            } else if !bytes.is_empty()
                                && !self.emit(TerminalEvent::Output(TerminalBytes(bytes.to_vec())))
                            {
                                return End::Failed(HostTerminalSessionError::Overflow);
                            }
                            // Empty binary frames after the replay are liveness probes.
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if sink.send(Message::Pong(payload)).await.is_err() {
                                return End::Failed(HostTerminalSessionError::Transport);
                            }
                        }
                        Some(Ok(Message::Pong(_) | Message::Frame(_))) => {}
                        Some(Ok(Message::Close(frame))) => {
                            let kind = match frame {
                                Some(frame) => {
                                    classify_close(u16::from(frame.code), frame.reason.as_str())
                                }
                                None => TerminalClose::Dropped,
                            };
                            return End::Server(kind);
                        }
                        Some(Err(_)) | None => {
                            return End::Failed(HostTerminalSessionError::Transport);
                        }
                    }
                }
            }
        }
    }
}

async fn run<D>(
    options: HostTerminalOptions,
    mut dial: Option<D>,
    commands: CommandReceiver<Command>,
    events: SyncSender<TerminalEvent>,
) where
    D: FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> + Send + 'static,
{
    let mut run = Run {
        events,
        commands,
        meta: None,
        cols: options.cols,
        rows: options.rows,
        expected_id: options.attach.clone(),
    };

    let end = match dial_once(&mut dial, options.clone()).await {
        Err(error) => {
            run.emit(TerminalEvent::Error(error));
            return;
        }
        Ok(description) => match connect(&description).await {
            Err(error) => {
                run.emit(TerminalEvent::Error(error));
                return;
            }
            Ok(socket) => run.socket_loop(socket).await,
        },
    };

    match end {
        End::Detached => {
            run.emit(TerminalEvent::State(TerminalState::Detached));
            run.emit(TerminalEvent::Closed(TerminalClose::Detached));
        }
        End::Server(kind) => {
            if kind == TerminalClose::ProcessExited {
                run.emit(TerminalEvent::Exit);
            }
            run.emit(TerminalEvent::Closed(kind));
        }
        End::Failed(error) => {
            run.emit(TerminalEvent::Error(error));
        }
        End::CloseRequested(terminal_id) => {
            let result = close_action(&mut dial, &run, &terminal_id).await;
            match result {
                Ok(()) => {
                    run.emit(TerminalEvent::Closed(TerminalClose::Normal));
                }
                Err(error) => {
                    run.emit(TerminalEvent::Error(error));
                }
            }
        }
    }
}

/// Dials the close action for `terminal_id`, waits for `{closed: true}` and the normal close.
async fn close_action<D>(
    dial: &mut Option<D>,
    run: &Run,
    terminal_id: &str,
) -> Result<(), HostTerminalSessionError>
where
    D: FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> + Send + 'static,
{
    let options = HostTerminalOptions {
        cols: run.cols,
        rows: run.rows,
        attach: Some(terminal_id.to_owned()),
        close: true,
        ..HostTerminalOptions::default()
    };
    let description = dial_once(dial, options).await?;
    let socket = connect(&description).await?;
    match tokio::time::timeout(CLOSE_ACK_TIMEOUT, await_close_ack(socket, terminal_id)).await {
        Ok(result) => result,
        Err(_) => Err(HostTerminalSessionError::CloseNotConfirmed),
    }
}

async fn await_close_ack(
    mut socket: Socket,
    terminal_id: &str,
) -> Result<(), HostTerminalSessionError> {
    let mut acknowledged = false;
    while let Some(frame) = socket.next().await {
        match frame {
            Ok(Message::Text(text)) => {
                if parse_close_ack(text.as_str()).as_deref() == Some(terminal_id) {
                    acknowledged = true;
                }
            }
            Ok(Message::Close(frame)) => {
                let normal = frame.is_some_and(|frame| u16::from(frame.code) == 1000);
                return if acknowledged && normal {
                    Ok(())
                } else {
                    Err(HostTerminalSessionError::CloseNotConfirmed)
                };
            }
            Ok(_) => {}
            Err(_) => return Err(HostTerminalSessionError::CloseNotConfirmed),
        }
    }
    Err(HostTerminalSessionError::CloseNotConfirmed)
}

/// Mints one ticket on the blocking pool. The dial closure is moved in and handed back, so the
/// same closure serves later dials.
async fn dial_once<D>(
    dial: &mut Option<D>,
    options: HostTerminalOptions,
) -> Result<HostTerminalDial, HostTerminalSessionError>
where
    D: FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> + Send + 'static,
{
    let Some(mut function) = dial.take() else {
        return Err(HostTerminalSessionError::Ended);
    };
    let (function, result) = tokio::task::spawn_blocking(move || {
        let result = function(&options);
        (function, result)
    })
    .await
    .map_err(|_| HostTerminalSessionError::Ended)?;
    *dial = Some(function);
    result.map_err(|error| HostTerminalSessionError::Dial(error.to_string()))
}

async fn connect(description: &HostTerminalDial) -> Result<Socket, HostTerminalSessionError> {
    let mut request = description
        .url()
        .into_client_request()
        .map_err(|_| HostTerminalSessionError::Config("terminal URL cannot be used"))?;
    let joined = description.protocols().join(", ");
    let protocol = HeaderValue::from_str(&joined)
        .map_err(|_| HostTerminalSessionError::Config("ticket cannot be sent"))?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", protocol);
    for (name, value) in description.headers() {
        if name.eq_ignore_ascii_case("sec-websocket-protocol") {
            continue;
        }
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| HostTerminalSessionError::Config("a request header name is invalid"))?;
        let mut header_value = HeaderValue::from_str(value)
            .map_err(|_| HostTerminalSessionError::Config("a request header value is invalid"))?;
        header_value.set_sensitive(true);
        request.headers_mut().insert(header_name, header_value);
    }
    let config = WebSocketConfig::default().max_message_size(Some(MAX_FRAME_BYTES));
    match tokio::time::timeout(
        CONNECT_TIMEOUT,
        connect_async_with_config(request, Some(config), false),
    )
    .await
    {
        Ok(Ok((socket, _response))) => Ok(socket),
        Ok(Err(_)) | Err(_) => Err(HostTerminalSessionError::Transport),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: &str = "\0HERMES_TERMINAL_META:";

    #[test]
    fn meta_frame_parses_its_fields_and_rejects_bad_types_and_ids() {
        let meta = parse_meta(&format!(
            "{META}{{\"terminalId\":\"t-1\",\"shell\":\"bash\",\"cwd\":\"/w\",\"reconnected\":true,\"truncated\":false,\"retentionSeconds\":60}}"
        ))
        .unwrap();
        assert_eq!(meta.terminal_id, "t-1");
        assert!(meta.reconnected);
        assert_eq!(meta.retention_seconds, Some(60));

        assert!(parse_meta("no prefix").is_err());
        assert!(parse_meta(&format!("{META}{{\"terminalId\":5}}")).is_err());
        assert!(
            parse_meta(&format!(
                "{META}{{\"terminalId\":\"t\",\"truncated\":\"yes\"}}"
            ))
            .is_err()
        );
        assert!(parse_meta(&format!("{META}{{\"terminalId\":\"   \"}}")).is_err());
        assert!(parse_meta(&format!("{META}{{\"terminalId\":\"a\\nb\"}}")).is_err());
    }

    #[test]
    fn meta_debug_hides_the_terminal_id() {
        let meta = parse_meta(&format!(
            "{META}{{\"terminalId\":\"secret-id\",\"cwd\":\"/home/x\"}}"
        ))
        .unwrap();
        let debug = format!("{meta:?}");
        assert!(!debug.contains("secret-id"), "{debug}");
        assert!(!debug.contains("/home/x"), "{debug}");
    }

    #[test]
    fn close_codes_map_to_stable_outcomes_and_only_process_exited_is_a_process_exit() {
        assert_eq!(classify_close(1000, ""), TerminalClose::Normal);
        assert_eq!(classify_close(1001, ""), TerminalClose::ViewerStopped);
        assert_eq!(classify_close(1011, ""), TerminalClose::StartFailed);
        assert_eq!(classify_close(1013, ""), TerminalClose::CapacityFull);
        assert_eq!(classify_close(4401, ""), TerminalClose::Unauthorized);
        assert_eq!(classify_close(4403, ""), TerminalClose::Forbidden);
        assert_eq!(classify_close(4404, ""), TerminalClose::Disabled);
        assert_eq!(classify_close(4408, ""), TerminalClose::PeerNotAllowed);
        assert_eq!(classify_close(4409, "taken"), TerminalClose::TakenOver);
        assert_eq!(
            classify_close(4410, "Process exited"),
            TerminalClose::ProcessExited
        );
        assert_eq!(
            classify_close(4410, "session expired"),
            TerminalClose::ExpiredOrRemoved
        );
        assert_eq!(classify_close(4999, ""), TerminalClose::Other(4999));
    }

    #[test]
    fn close_ack_must_say_closed_true_with_an_id() {
        assert_eq!(
            parse_close_ack(r#"{"terminalId":"t-1","closed":true}"#).as_deref(),
            Some("t-1")
        );
        assert!(parse_close_ack(r#"{"terminalId":"t-1","closed":false}"#).is_none());
        assert!(parse_close_ack(r#"{"closed":true}"#).is_none());
        assert!(parse_close_ack("not json").is_none());
    }

    #[test]
    fn resize_frame_is_the_text_sequence_and_validates_size() {
        assert_eq!(resize_frame(100, 30).unwrap(), "\x1b[RESIZE:100;30]");
        assert!(resize_frame(0, 30).is_err());
        assert!(resize_frame(100, 1001).is_err());
    }

    #[test]
    fn consecutive_resizes_are_coalesced_to_the_last_size() {
        let out = coalesce(vec![
            Command::Resize(80, 24),
            Command::Resize(90, 30),
            Command::Write(b"x".to_vec()),
            Command::Resize(100, 40),
            Command::Resize(120, 50),
        ]);
        assert_eq!(out.len(), 3);
        assert!(matches!(out[0], Command::Resize(90, 30)));
        assert!(matches!(out[1], Command::Write(_)));
        assert!(matches!(out[2], Command::Resize(120, 50)));
    }

    #[test]
    fn session_input_limits_are_enforced_before_queueing() {
        let (command_tx, _command_rx) = channel(COMMAND_QUEUE);
        let (_event_tx, event_rx) = sync_channel::<TerminalEvent>(1);
        let session = HostTerminalSession {
            commands: command_tx,
            events: Some(event_rx),
        };
        assert!(session.write(Vec::new()).is_ok());
        assert_eq!(
            session.write(vec![0; MAX_INPUT_BYTES + 1]),
            Err(HostTerminalSessionError::Config("input is too large"))
        );
        assert!(session.resize(0, 1).is_err());
    }

    #[test]
    fn terminal_bytes_debug_reports_only_the_length() {
        let bytes = TerminalBytes(b"secret output".to_vec());
        assert_eq!(format!("{bytes:?}"), "<13 bytes>");
    }
}
