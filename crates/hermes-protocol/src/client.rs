//! Blocking facade over a dedicated Tokio thread that owns one Hermes gateway WebSocket.
//!
//! The UI thread never awaits: [`GatewayClient::request`] sends work to the connection thread and
//! waits on a bounded channel, while events and server→client requests arrive through [`Notice`].

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};

use crate::attach::GatewayTarget;
use crate::error::ProtocolError;
use crate::model::{CapabilitiesResult, ClientIdentity, GatewayEvent};

/// Time a dial may spend on TCP, TLS, WebSocket upgrade and the initial handshake.
const CONNECT_DEADLINE: Duration = Duration::from_secs(20);
/// The gateway advertises a heartbeat; ping at this cadence and drop a silent socket. A restarted
/// gateway normally closes the TCP socket immediately; this catches the half-open case sooner.
const PING_EVERY: Duration = Duration::from_secs(10);
const SILENCE_DEADLINE: Duration = Duration::from_secs(40);
/// User-facing default for ordinary RPCs.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Relay close code: the standalone `hermes serve` relay could not reach the gateway.
pub const WS_CLOSE_GATEWAY_UNAVAILABLE: u16 = 4513;
/// Relay close code: the relay lost its loopback socket to the gateway without a close frame.
pub const WS_CLOSE_GATEWAY_LOST: u16 = 4514;
use crate::server_requests::is_supported_server_request;

/// Gateway close: the connection was refused (chat disabled, origin or peer checks, no authority).
pub const WS_CLOSE_FORBIDDEN: u16 = 4403;
/// Gateway close: the gateway removed this connection (`Gateway removed`).
pub const WS_CLOSE_GATEWAY_REMOVED: u16 = 4404;
/// Gateway close: the gateway could not complete the connection.
pub const WS_CLOSE_INTERNAL_ERROR: u16 = 4500;

/// Readable text for the gateway's own close codes (HER-297). Other codes keep the raw reason.
pub fn gateway_close_message(code: u16) -> Option<&'static str> {
    match code {
        WS_CLOSE_FORBIDDEN => {
            Some("the gateway refused this connection (chat is off or access is not allowed)")
        }
        WS_CLOSE_GATEWAY_REMOVED => Some("the gateway removed this connection"),
        WS_CLOSE_INTERNAL_ERROR => Some("the gateway could not complete this connection"),
        _ => None,
    }
}

/// True for close codes emitted by the relay when the upstream gateway is unavailable or lost.
pub fn is_relay_gateway_close_code(code: Option<u16>) -> bool {
    matches!(
        code,
        Some(WS_CLOSE_GATEWAY_UNAVAILABLE | WS_CLOSE_GATEWAY_LOST)
    )
}

#[derive(Debug, Clone, Copy)]
struct Heartbeat {
    every: Duration,
    silence: Duration,
}

impl Default for Heartbeat {
    fn default() -> Self {
        Self {
            every: PING_EVERY,
            silence: SILENCE_DEADLINE,
        }
    }
}

/// Something that happened on the gateway connection and needs UI-thread attention.
#[derive(Debug, Clone)]
pub enum Notice {
    /// A gateway notification (`message.delta`, `tool.start`, ...).
    Event(GatewayEvent),
    /// The gateway asked this client for a decision. Answer with [`GatewayClient::respond`].
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    /// The gateway asked for a capability Phase 0 does not implement; the client already answered
    /// with a JSON-RPC method-not-found error so the gateway is not left waiting.
    UnsupportedServerRequest { method: String },
    /// The socket ended. No further requests can succeed on this client. `code` is the
    /// WebSocket close code when the peer sent a close frame (relay codes 4513/4514 are
    /// [`WS_CLOSE_GATEWAY_UNAVAILABLE`] / [`WS_CLOSE_GATEWAY_LOST`]).
    Closed { reason: String, code: Option<u16> },
}

#[derive(Debug, Clone, Deserialize)]
struct RpcErrorBody {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct IncomingFrame {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<RpcErrorBody>,
}

/// A frame read from the socket, classified for the connection loop.
#[derive(Debug)]
pub(crate) enum ClassifiedFrame {
    Response {
        id: Value,
        result: Result<Value, ProtocolError>,
    },
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    Event(GatewayEvent),
    Ignored,
}

fn parse_frame(text: &str) -> Result<ClassifiedFrame, ProtocolError> {
    // Parse to Value first: serde also accepts JSON arrays as structs (positional fields), and a
    // gateway frame must always be a JSON object.
    let value: Value = serde_json::from_str(text)
        .map_err(|error| ProtocolError::InvalidFrame(format!("invalid JSON ({error})")))?;
    if !value.is_object() {
        return Err(ProtocolError::InvalidFrame(
            "frame is not a JSON object".to_owned(),
        ));
    }
    let frame: IncomingFrame = serde_json::from_value(value)
        .map_err(|error| ProtocolError::InvalidFrame(format!("bad frame shape ({error})")))?;
    if let Some(method) = frame.method {
        if let Some(id) = frame.id {
            // A server→client request has both id and method. `params` may be absent.
            return Ok(ClassifiedFrame::ServerRequest {
                id,
                method,
                params: frame.params.unwrap_or(Value::Null),
            });
        }
        if method == "event" {
            let params = frame.params.unwrap_or(Value::Null);
            let event: GatewayEvent = serde_json::from_value(params)
                .map_err(|error| ProtocolError::InvalidFrame(format!("bad event ({error})")))?;
            return Ok(ClassifiedFrame::Event(event));
        }
        return Ok(ClassifiedFrame::Ignored);
    }
    if let Some(id) = frame.id {
        let result = if let Some(error) = frame.error {
            Err(ProtocolError::rpc(error.code, error.message, error.data))
        } else {
            Ok(frame.result.unwrap_or(Value::Null))
        };
        return Ok(ClassifiedFrame::Response { id, result });
    }
    Ok(ClassifiedFrame::Ignored)
}

fn id_key(id: &Value) -> Option<u64> {
    id.as_u64()
}

enum Command {
    Request {
        id: u64,
        method: String,
        params: Value,
        reply: SyncSender<Result<Value, ProtocolError>>,
    },
    Respond {
        id: Value,
        result: Result<Value, (i64, String)>,
        // Kept so the caller's send is not acknowledged until the response is queued.
        reply: Option<SyncSender<Result<(), ProtocolError>>>,
    },
    Close,
}

/// Cloneable handle to one live gateway connection. Dropping every clone closes the socket.
#[derive(Clone)]
pub struct GatewayClient {
    commands: UnboundedSender<Command>,
    next_id: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
    /// Active gateway profile/bot applied to profile-scoped RPC methods.
    profile: Arc<std::sync::Mutex<Option<String>>>,
}

impl std::fmt::Debug for GatewayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayClient")
            .field("closed", &self.closed.load(Ordering::Acquire))
            .finish()
    }
}

/// One connection attempt. Take the receiver with [`Connection::take_notices`] and drain it; a
/// dropped receiver stops delivery and ends the connection on the next event.
pub struct Connection {
    pub client: GatewayClient,
    notices: Option<Receiver<Notice>>,
    pub target: GatewayTarget,
    pub capabilities: CapabilitiesResult,
    join: Option<JoinHandle<()>>,
}

impl Connection {
    /// Move the notice receiver to a dedicated UI bridge thread. Can be called once.
    pub fn take_notices(&mut self) -> Option<Receiver<Notice>> {
        self.notices.take()
    }

    /// True when the gateway advertised `method` in its capabilities and this client supports it.
    pub fn supports_server_request(&self, method: &str) -> bool {
        crate::server_requests::server_request_negotiated(&self.capabilities, method)
    }

    /// Wait for the connection thread to finish. Useful in tests; normal apps just drop the handle.
    pub fn join(mut self) {
        self.client.close();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.client.close();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl GatewayClient {
    /// Dial `target`, wait for `gateway.ready`, send `client.capabilities`, and return a handle.
    /// Blocks only until the handshake settles, never for an event.
    pub fn connect(
        target: GatewayTarget,
        identity: ClientIdentity,
    ) -> Result<Connection, ProtocolError> {
        Self::connect_with_heartbeat(target, identity, Heartbeat::default())
    }

    fn connect_with_heartbeat(
        target: GatewayTarget,
        identity: ClientIdentity,
        heartbeat: Heartbeat,
    ) -> Result<Connection, ProtocolError> {
        let (command_tx, command_rx) = unbounded_channel();
        let (notice_tx, notice_rx) = channel();
        let (ready_tx, ready_rx) = sync_channel(1);
        let client = GatewayClient {
            commands: command_tx,
            next_id: Arc::new(AtomicU64::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
            profile: Arc::new(std::sync::Mutex::new(None)),
        };
        let thread_client = client.clone();
        let thread_target = target.clone();
        let join = std::thread::Builder::new()
            .name("hermes-gateway".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready_tx.send(Err(ProtocolError::Transport(format!(
                            "could not create connection runtime: {error}"
                        ))));
                        return;
                    }
                };
                runtime.block_on(connection_main(
                    thread_client,
                    thread_target,
                    command_rx,
                    notice_tx,
                    ready_tx,
                    identity,
                    heartbeat,
                ));
            })
            .map_err(|error| {
                ProtocolError::Transport(format!("could not spawn connection thread: {error}"))
            })?;

        match ready_rx.recv_timeout(CONNECT_DEADLINE + Duration::from_secs(2)) {
            Ok(Ok(capabilities)) => Ok(Connection {
                client,
                notices: Some(notice_rx),
                target,
                capabilities,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                // The thread owns its own deadline; if it failed to report there is no handle to
                // keep open. Dropping the command channel makes it stop once it returns.
                Err(ProtocolError::HandshakeTimeout)
            }
        }
    }

    /// Send one JSON-RPC request. Safe from any thread; do not call on the UI thread with a long
    /// timeout. Returns the raw `result` value.
    /// Set the active profile/bot for profile-scoped RPCs (`None` sends no profile field).
    pub fn set_profile(&self, profile: Option<&str>) {
        let value = profile
            .map(str::trim)
            .filter(|profile| !profile.is_empty())
            .map(str::to_owned);
        *self
            .profile
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }

    pub fn request(&self, method: &str, params: Value) -> Result<Value, ProtocolError> {
        self.request_with_timeout(method, params, DEFAULT_REQUEST_TIMEOUT)
    }

    /// Send a request scoped explicitly to `profile` (for example `profiles.configure` editing a
    /// bot that is not the active chat profile). Overrides the shared active profile for this one
    /// request without changing it.
    pub fn request_for_profile(
        &self,
        profile: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, ProtocolError> {
        self.request_inner(method, params, Some(profile), DEFAULT_REQUEST_TIMEOUT)
    }

    pub fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ProtocolError> {
        self.request_inner(method, params, None, timeout)
    }

    fn request_inner(
        &self,
        method: &str,
        params: Value,
        explicit_profile: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, ProtocolError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ProtocolError::Disconnected("connection closed".to_owned()));
        }
        let params = {
            let profile = match explicit_profile.map(str::trim).filter(|p| !p.is_empty()) {
                Some(profile) => profile.to_owned(),
                None => self
                    .profile
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
                    .unwrap_or_default(),
            };
            apply_profile(method, params, Some(profile.as_str()))
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply_tx, reply_rx) = sync_channel(1);
        self.commands
            .send(Command::Request {
                id,
                method: method.to_owned(),
                params,
                reply: reply_tx,
            })
            .map_err(|_| ProtocolError::Disconnected("connection thread stopped".to_owned()))?;
        match reply_rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(ProtocolError::Timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(ProtocolError::Disconnected("connection closed".to_owned()))
            }
        }
    }

    /// Answer a [`Notice::ServerRequest`] with a successful JSON-RPC result.
    pub fn respond(&self, id: Value, result: Value) -> Result<(), ProtocolError> {
        self.respond_inner(id, Ok(result))
    }

    /// Answer a server request with a JSON-RPC error.
    pub fn respond_error(&self, id: Value, code: i64, message: &str) -> Result<(), ProtocolError> {
        self.respond_inner(id, Err((code, message.to_owned())))
    }

    fn respond_inner(
        &self,
        id: Value,
        result: Result<Value, (i64, String)>,
    ) -> Result<(), ProtocolError> {
        let (reply_tx, reply_rx) = sync_channel(1);
        self.commands
            .send(Command::Respond {
                id,
                result,
                reply: Some(reply_tx),
            })
            .map_err(|_| ProtocolError::Disconnected("connection thread stopped".to_owned()))?;
        match reply_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(result) => result,
            Err(_) => Err(ProtocolError::Disconnected(
                "connection closed before the response was queued".to_owned(),
            )),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Ask the connection thread to close. Idempotent.
    pub fn close(&self) {
        let _ = self.commands.send(Command::Close);
    }
}

fn request_frame(id: u64, method: &str, params: Value) -> Message {
    Message::Text(
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            .to_string()
            .into(),
    )
}

fn response_frame(id: Value, result: Result<Value, (i64, String)>) -> Message {
    let body = match result {
        Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message}
        }),
    };
    Message::Text(body.to_string().into())
}

async fn read_ready(
    stream: &mut (
             impl futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
             + Unpin
         ),
) -> Result<GatewayEvent, ProtocolError> {
    loop {
        match stream.next().await {
            Some(Ok(Message::Text(text))) => match parse_frame(text.as_str())? {
                ClassifiedFrame::Event(event) if event.kind == "gateway.ready" => return Ok(event),
                _ => continue,
            },
            Some(Ok(Message::Ping(payload))) => {
                // tokio-tungstenite queues the pong automatically while polling, so keep reading.
                let _ = payload;
                continue;
            }
            Some(Ok(Message::Close(frame))) => {
                let reason = frame
                    .map(|f| format!("{} {}", u16::from(f.code), f.reason))
                    .unwrap_or_else(|| "gateway closed the socket during handshake".to_owned());
                return Err(ProtocolError::Handshake(reason));
            }
            Some(Ok(Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => continue,
            Some(Err(error)) => return Err(ProtocolError::Handshake(error.to_string())),
            None => {
                return Err(ProtocolError::Handshake(
                    "socket ended before gateway.ready".to_owned(),
                ));
            }
        }
    }
}

/// Inject the active profile into the JSON-RPC methods whose contract accepts a `profile`
/// envelope field (matching Hermes Desktop's profile-scoped routing).
fn apply_profile(method: &str, params: Value, profile: Option<&str>) -> Value {
    let Some(profile) = profile.map(str::trim).filter(|profile| !profile.is_empty()) else {
        return params;
    };
    let accepts_profile = matches!(
        method,
        "session.create"
            | "session.resume"
            | "session.history"
            | "session.list"
            | "session.events.since"
            | "session.info"
            | "session.search"
            | "session.export"
            | "session.active_list"
            | "session.activate"
            | "session.detach"
            | "session.transcript"
            | "session.delete"
            | "session.title"
            | "session.archive"
            | "session.mutate"
            | "prompt.submit"
            | "prompt.receipt"
            | "prompt.cancel"
            | "prompt.replace_queued"
            | "prompt.resume_queue"
            | "prompt.resolve_unknown"
            | "prompt.recheck_detached_hold"
            | "session.usage"
            | "session.stats"
            | "session.account_usage"
            | "session.context_breakdown"
            | "session.workspace.move"
            | "rollback.list"
            | "rollback.restore"
            | "rollback.diff"
            | "rollback.session_diff"
            | "subagent.list"
            | "subagent.tail"
            | "subagent.steer"
            | "subagent.interrupt"
            | "session.control.read"
            | "session.control"
            | "session.steer"
            | "session.redirect"
            | "session.interrupt"
            | "approval.respond"
            | "clarify.respond"
            | "clarify.lock"
            | "config.set"
            | "model.options"
            | "image.attach"
            | "image.attach_bytes"
            | "image.detach"
            | "file.attach"
            | "profiles.list"
            | "profiles.describe"
            | "profiles.configure"
            | "profiles.set_asset"
            | "profiles.get_asset"
            | "profiles.create"
            | "config.get"
            | "projects.tree"
            | "commands.catalog"
            | "complete.slash"
            | "complete.path"
            | "slash.exec"
            | "command.dispatch"
            | "prompt.history.list"
            | "prompt.history.add"
    );
    if !accepts_profile {
        return params;
    }
    match params {
        Value::Object(mut object) => {
            object.insert("profile".to_owned(), json!(profile));
            Value::Object(object)
        }
        other => other,
    }
}

async fn connection_main(
    client: GatewayClient,
    target: GatewayTarget,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    notice_tx: Sender<Notice>,
    ready_tx: SyncSender<Result<CapabilitiesResult, ProtocolError>>,
    identity: ClientIdentity,
    heartbeat: Heartbeat,
) {
    let result = establish(&target, &notice_tx, &identity).await;
    let (mut sink, mut stream, capabilities, ready_event) = match result {
        Ok(parts) => parts,
        Err(error) => {
            client.closed.store(true, Ordering::Release);
            let _ = ready_tx.send(Err(error));
            return;
        }
    };
    if notice_tx.send(Notice::Event(ready_event)).is_err() {
        client.closed.store(true, Ordering::Release);
        let _ = ready_tx.send(Ok(capabilities));
        return;
    }
    let _ = ready_tx.send(Ok(capabilities));

    let mut pending: HashMap<u64, SyncSender<Result<Value, ProtocolError>>> = HashMap::new();
    let mut last_inbound = Instant::now();
    let mut ping = tokio::time::interval(heartbeat.every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await; // consume the immediately-ready first tick
    let reason;
    let mut close_code: Option<u16> = None;
    let mut intentional = false;

    'outer: loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else {
                    reason = "client handle dropped".to_owned();
                    intentional = true;
                    break 'outer;
                };
                match command {
                    Command::Request { id, method, params, reply } => {
                        pending.insert(id, reply);
                        if let Err(error) = sink.send(request_frame(id, &method, params)).await {
                            let message = format!("send failed: {error}");
                            if let Some(reply) = pending.remove(&id) {
                                let _ = reply.send(Err(ProtocolError::Disconnected(message.clone())));
                            }
                            reason = message;
                            break 'outer;
                        }
                    }
                    Command::Respond { id, result, reply } => {
                        let outcome = sink.send(response_frame(id, result)).await
                            .map_err(|error| ProtocolError::Disconnected(format!("send failed: {error}")));
                        if let Some(reply) = reply {
                            let _ = reply.send(outcome.clone());
                        }
                        if let Err(error) = outcome {
                            reason = error.to_string();
                            break 'outer;
                        }
                    }
                    Command::Close => {
                        let _ = sink.send(Message::Close(None)).await;
                        let _ = sink.flush().await;
                        reason = "closed by client".to_owned();
                        intentional = true;
                        break 'outer;
                    }
                }
            }
            message = stream.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        last_inbound = Instant::now();
                        match parse_frame(text.as_str()) {
                            Ok(ClassifiedFrame::Response { id, result }) => {
                                if let Some(key) = id_key(&id)
                                    && let Some(reply) = pending.remove(&key) {
                                        let _ = reply.send(result);
                                    }
                            }
                            Ok(ClassifiedFrame::Event(event)) => {
                                if notice_tx.send(Notice::Event(event)).is_err() {
                                    reason = "UI notice receiver dropped".to_owned();
                                    intentional = true;
                                    break 'outer;
                                }
                            }
                            Ok(ClassifiedFrame::ServerRequest { id, method, params }) => {
                                if is_supported_server_request(&method) {
                                    let notice = Notice::ServerRequest { id: id.clone(), method: method.clone(), params };
                                    if notice_tx.send(notice).is_err() {
                                        reason = "UI notice receiver dropped".to_owned();
                                        intentional = true;
                                        break 'outer;
                                    }
                                } else {
                                    // Keep the gateway from waiting on a capability this spike
                                    // does not implement, and tell the UI so it can say so.
                                    let body = response_frame(
                                        id,
                                        Err((-32601, format!("hermes-rune-spike does not implement `{method}`"))),
                                    );
                                    let _ = sink.send(body).await;
                                    let _ = notice_tx.send(Notice::UnsupportedServerRequest { method });
                                }
                            }
                            Ok(ClassifiedFrame::Ignored) => {}
                            Err(error) => {
                                // The post-loop path sends the single `Closed` notice with this
                                // reason after pending RPCs have been failed.
                                reason = error.to_string();
                                break 'outer;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_inbound = Instant::now();
                        if let Err(error) = sink.send(Message::Pong(payload)).await {
                            reason = format!("pong failed: {error}");
                            break 'outer;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_inbound = Instant::now();
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let (message, code) = match frame {
                            Some(frame) => {
                                let code = u16::from(frame.code);
                                let message = match gateway_close_message(code) {
                                    Some(readable) => {
                                        format!("gateway closed the socket: {readable} (code {code})")
                                    }
                                    None => {
                                        format!("gateway closed the socket ({code} {})", frame.reason)
                                    }
                                };
                                (message, Some(code))
                            }
                            None => ("gateway closed the socket".to_owned(), None),
                        };
                        reason = message;
                        close_code = code;
                        break 'outer;
                    }
                    Some(Ok(Message::Binary(_) | Message::Frame(_))) => {}
                    Some(Err(error)) => {
                        reason = format!("gateway read failed: {error}");
                        break 'outer;
                    }
                    None => {
                        reason = "gateway socket ended".to_owned();
                        break 'outer;
                    }
                }
            }
            _ = ping.tick() => {
                if last_inbound.elapsed() > heartbeat.silence {
                    reason = "gateway stopped responding to heartbeats".to_owned();
                    break 'outer;
                }
                if let Err(error) = sink.send(Message::Ping(b"hermes-rune".to_vec().into())).await {
                    reason = format!("heartbeat failed: {error}");
                    break 'outer;
                }
            }
        }
    }

    client.closed.store(true, Ordering::Release);
    let failure = ProtocolError::Disconnected(reason.clone());
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(failure.clone()));
    }
    if !intentional {
        let _ = notice_tx.send(Notice::Closed {
            reason,
            code: close_code,
        });
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn establish(
    target: &GatewayTarget,
    notice_tx: &Sender<Notice>,
    identity: &ClientIdentity,
) -> Result<
    (
        futures_util::stream::SplitSink<Socket, Message>,
        futures_util::stream::SplitStream<Socket>,
        CapabilitiesResult,
        GatewayEvent,
    ),
    ProtocolError,
> {
    let mut request = target.url.as_str().into_client_request().map_err(|error| {
        ProtocolError::Config(format!(
            "gateway URL cannot be used for a WebSocket: {error}"
        ))
    })?;
    if !target.protocols.is_empty() {
        let joined = target.protocols.join(", ");
        let value = HeaderValue::from_str(&joined).map_err(|error| {
            ProtocolError::Config(format!("invalid WebSocket protocol header: {error}"))
        })?;
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", value);
    }
    for (name, value) in &target.headers {
        if name.eq_ignore_ascii_case("sec-websocket-protocol") {
            continue;
        }
        let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
            ProtocolError::Config(format!("invalid request header `{name}`: {error}"))
        })?;
        let mut header_value = HeaderValue::from_str(value).map_err(|error| {
            ProtocolError::Config(format!(
                "invalid value for request header `{name}`: {error}"
            ))
        })?;
        header_value.set_sensitive(true);
        request.headers_mut().insert(header_name, header_value);
    }
    let connect_deadline = tokio::time::Instant::now() + CONNECT_DEADLINE;
    let (socket, _response) =
        match tokio::time::timeout_at(connect_deadline, connect_async(request)).await {
            Ok(Ok(pair)) => pair,
            Ok(Err(error)) => return Err(ProtocolError::Transport(error.to_string())),
            Err(_) => return Err(ProtocolError::HandshakeTimeout),
        };
    let (mut sink, mut stream) = socket.split();
    let ready_event = tokio::time::timeout_at(connect_deadline, read_ready(&mut stream))
        .await
        .map_err(|_| ProtocolError::HandshakeTimeout)??;

    // The gateway is ready; the first request is the capabilities probe. Events may race ahead of
    // its reply, so answer requests and buffer notices while waiting.
    let caps_params = json!({
        "server_requests": true,
        "client": identity,
    });
    sink.send(request_frame(1, "client.capabilities", caps_params))
        .await
        .map_err(|error| {
            ProtocolError::Handshake(format!("could not send client.capabilities: {error}"))
        })?;

    let mut capabilities: Option<CapabilitiesResult> = None;
    let mut buffered: Vec<Notice> = Vec::new();
    while capabilities.is_none() {
        let next = tokio::time::timeout_at(connect_deadline, stream.next())
            .await
            .map_err(|_| ProtocolError::HandshakeTimeout)?;
        match next {
            Some(Ok(Message::Text(text))) => match parse_frame(text.as_str())? {
                ClassifiedFrame::Response { id, result } if id_key(&id) == Some(1) => {
                    let value = result.map_err(|error| {
                        ProtocolError::Handshake(format!("client.capabilities failed: {error}"))
                    })?;
                    capabilities = Some(serde_json::from_value(value).map_err(|error| {
                        ProtocolError::Handshake(format!("bad client.capabilities result: {error}"))
                    })?);
                }
                ClassifiedFrame::Response { .. } => {}
                ClassifiedFrame::Event(event) => {
                    buffered.push(Notice::Event(event));
                }
                ClassifiedFrame::ServerRequest { id, method, params } => {
                    if is_supported_server_request(&method) {
                        buffered.push(Notice::ServerRequest { id, method, params });
                    } else {
                        let body = response_frame(
                            id,
                            Err((
                                -32601,
                                format!("hermes-rune-spike does not implement `{method}`"),
                            )),
                        );
                        sink.send(body).await.map_err(|error| {
                            ProtocolError::Handshake(format!(
                                "could not refuse `{method}`: {error}"
                            ))
                        })?;
                        buffered.push(Notice::UnsupportedServerRequest { method });
                    }
                }
                ClassifiedFrame::Ignored => {}
            },
            Some(Ok(Message::Ping(payload))) => {
                sink.send(Message::Pong(payload))
                    .await
                    .map_err(|error| ProtocolError::Handshake(format!("pong failed: {error}")))?;
            }
            Some(Ok(Message::Close(frame))) => {
                let reason = frame
                    .map(|f| format!("{} {}", u16::from(f.code), f.reason))
                    .unwrap_or_else(|| "gateway closed the socket during handshake".to_owned());
                return Err(ProtocolError::Handshake(reason));
            }
            Some(Ok(Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => {}
            Some(Err(error)) => return Err(ProtocolError::Transport(error.to_string())),
            None => {
                return Err(ProtocolError::Handshake(
                    "socket ended during capabilities probe".to_owned(),
                ));
            }
        }
    }

    for notice in buffered {
        let _ = notice_tx.send(notice);
    }

    Ok((sink, stream, capabilities.unwrap_or_default(), ready_event))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_event_notification_envelope_and_keeps_extra_stamps() {
        let frame = r#"{"jsonrpc":"2.0","method":"event","params":{"type":"message.delta","session_id":"s1","seq":7,"replay_epoch":"e","payload":{"text":"hi","future":1}}}"#;
        match parse_frame(frame).unwrap() {
            ClassifiedFrame::Event(event) => {
                assert_eq!(event.kind, "message.delta");
                assert_eq!(event.session_id.as_deref(), Some("s1"));
                assert_eq!(event.seq, Some(7));
                assert_eq!(event.payload["text"], "hi");
            }
            other => panic!("expected event, got {other:?}"),
        }
    }

    #[test]
    fn parses_rpc_error_and_server_request_distinctly() {
        let response =
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"nope","data":{"x":1}}}"#;
        match parse_frame(response).unwrap() {
            ClassifiedFrame::Response { id, result } => {
                assert_eq!(id, json!(4));
                assert!(result.is_err());
            }
            other => panic!("expected response, got {other:?}"),
        }
        let request =
            r#"{"jsonrpc":"2.0","id":"srv-1","method":"approval","params":{"session_id":"s"}}"#;
        match parse_frame(request).unwrap() {
            ClassifiedFrame::ServerRequest { id, method, params } => {
                assert_eq!(id, json!("srv-1"));
                assert_eq!(method, "approval");
                assert_eq!(params["session_id"], "s");
            }
            other => panic!("expected server request, got {other:?}"),
        }
    }

    #[test]
    fn active_profile_is_injected_only_for_profile_scoped_methods() {
        assert_eq!(
            apply_profile("session.list", json!({"limit": 5}), Some("karolina")),
            json!({"limit": 5, "profile": "karolina"})
        );
        assert_eq!(
            apply_profile(
                "model.options",
                json!({"profile": "stale", "fresh": true}),
                Some("scribe")
            ),
            json!({"profile": "scribe", "fresh": true})
        );
        assert_eq!(
            apply_profile(
                "clarify.respond",
                json!({"prompt_id": "p"}),
                Some("karolina")
            ),
            json!({"prompt_id": "p", "profile": "karolina"})
        );
        assert_eq!(
            apply_profile(
                "clarify.lock",
                json!({"request_id": "b", "question_id": "q1", "answer": "x"}),
                Some("karolina")
            ),
            json!({"request_id": "b", "question_id": "q1", "answer": "x", "profile": "karolina"})
        );
        for method in [
            "session.search",
            "session.export",
            "session.active_list",
            "session.activate",
            "session.detach",
            "session.transcript",
        ] {
            assert_eq!(
                apply_profile(method, json!({"session_id": "s"}), Some("karolina")),
                json!({"session_id": "s", "profile": "karolina"}),
                "profile missing for {method}"
            );
        }
        assert_eq!(
            apply_profile("complete.slash", json!({"text": "/he"}), Some("karolina")),
            json!({"text": "/he", "profile": "karolina"})
        );
        assert_eq!(
            apply_profile(
                "complete.path",
                json!({"word": "@file:src"}),
                Some("karolina")
            ),
            json!({"word": "@file:src", "profile": "karolina"})
        );
        assert_eq!(
            apply_profile("commands.catalog", json!({}), Some("karolina")),
            json!({"profile": "karolina"})
        );
        assert_eq!(
            apply_profile(
                "slash.exec",
                json!({"session_id": "rt", "command": "/help"}),
                Some("karolina")
            ),
            json!({"session_id": "rt", "command": "/help", "profile": "karolina"})
        );
        assert_eq!(
            apply_profile("prompt.history.list", json!({}), Some("karolina")),
            json!({"profile": "karolina"})
        );
        assert_eq!(
            apply_profile(
                "prompt.history.add",
                json!({"text": "run the tests"}),
                Some("karolina")
            ),
            json!({"text": "run the tests", "profile": "karolina"})
        );
        assert_eq!(
            apply_profile("prompt.history.list", json!({}), Some("karolina")),
            json!({"profile": "karolina"})
        );
        for method in [
            "prompt.receipt",
            "prompt.cancel",
            "prompt.replace_queued",
            "prompt.resume_queue",
            "prompt.resolve_unknown",
            "prompt.recheck_detached_hold",
            "session.usage",
            "session.stats",
            "session.account_usage",
            "session.context_breakdown",
            "session.workspace.move",
            "rollback.list",
            "rollback.restore",
            "rollback.diff",
            "rollback.session_diff",
            "subagent.list",
            "subagent.tail",
            "subagent.steer",
            "subagent.interrupt",
            "session.control.read",
            "session.control",
        ] {
            assert_eq!(
                apply_profile(method, json!({"session_id": "s"}), Some("karolina")),
                json!({"session_id": "s", "profile": "karolina"}),
                "profile missing for {method}"
            );
        }
        assert_eq!(
            apply_profile("session.list", json!({"limit": 5}), None),
            json!({"limit": 5})
        );
        assert_eq!(
            apply_profile("session.list", json!({"limit": 5}), Some("   ")),
            json!({"limit": 5})
        );
    }

    #[test]
    fn malformed_frames_are_reported_not_panicked() {
        assert!(matches!(
            parse_frame("not json"),
            Err(ProtocolError::InvalidFrame(_))
        ));
        assert!(matches!(
            parse_frame("[]"),
            Err(ProtocolError::InvalidFrame(_))
        ));
        assert!(matches!(
            parse_frame(r#"{"jsonrpc":"2.0","method":"event","params":{"no_type":1}}"#),
            Err(ProtocolError::InvalidFrame(_))
        ));
    }

    #[test]
    fn event_envelope_keeps_seq_epoch_generation_and_replayed_flag() {
        let frame = r#"{"jsonrpc":"2.0","method":"event","params":{"type":"message.delta","session_id":"s1","seq":42,"replay_epoch":"epoch-7","execution_generation":9,"replayed":true,"payload":{"text":"hi"}}}"#;
        match parse_frame(frame).unwrap() {
            ClassifiedFrame::Event(event) => {
                assert_eq!(event.seq, Some(42));
                assert_eq!(event.replay_epoch.as_deref(), Some("epoch-7"));
                assert_eq!(event.execution_generation, Some(9));
                assert!(event.replayed);
            }
            other => panic!("expected event, got {other:?}"),
        }
    }

    #[test]
    fn relay_close_codes_are_classified_and_normal_closes_are_not() {
        assert!(is_relay_gateway_close_code(Some(
            WS_CLOSE_GATEWAY_UNAVAILABLE
        )));
        assert!(is_relay_gateway_close_code(Some(WS_CLOSE_GATEWAY_LOST)));
        assert!(!is_relay_gateway_close_code(Some(1000)));
        assert!(!is_relay_gateway_close_code(None));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn silent_gateway_is_dropped_by_the_liveness_deadline() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;

        use crate::resolve_remote;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            ws.send(Message::Text(
                json!({
                    "jsonrpc": "2.0",
                    "method": "event",
                    "params": {"type": "gateway.ready", "payload": {}}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            let mut caps_sent = false;
            while !caps_sent {
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                    if frame["method"] == "client.capabilities" {
                        ws.send(Message::Text(
                            json!({
                                "jsonrpc": "2.0",
                                "id": frame["id"],
                                "result": {"server_requests": ["approval"]}
                            })
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                        caps_sent = true;
                    }
                }
            }
            // Stay connected without reading or answering the client's pings.
            tokio::time::sleep(Duration::from_millis(900)).await;
            drop(ws);
        });

        let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
        let mut connection = GatewayClient::connect_with_heartbeat(
            target,
            ClientIdentity::default(),
            Heartbeat {
                every: Duration::from_millis(30),
                silence: Duration::from_millis(120),
            },
        )
        .unwrap();
        let notices = connection.take_notices().expect("notices available");
        let closed = loop {
            let notice = notices
                .recv_timeout(Duration::from_secs(2))
                .expect("liveness close before deadline");
            if let Notice::Closed { reason, code } = notice {
                break (reason, code);
            }
        };
        assert!(
            closed.0.contains("heartbeats"),
            "unexpected close reason: {}",
            closed.0
        );
        assert_eq!(closed.1, None);
        connection.join();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }
}

#[cfg(test)]
mod ws_close_tests {
    use super::*;

    #[test]
    fn ws_close_codes_have_readable_messages_and_others_keep_the_raw_reason() {
        assert!(
            gateway_close_message(WS_CLOSE_FORBIDDEN)
                .unwrap()
                .contains("refused")
        );
        assert!(
            gateway_close_message(WS_CLOSE_GATEWAY_REMOVED)
                .unwrap()
                .contains("removed")
        );
        assert!(
            gateway_close_message(WS_CLOSE_INTERNAL_ERROR)
                .unwrap()
                .contains("could not")
        );
        assert_eq!(gateway_close_message(1000), None);
        assert_eq!(
            gateway_close_message(4513),
            None,
            "relay codes keep their own classification"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refusal_close_frame_reaches_the_ui_with_a_readable_message_and_its_code() {
        use futures_util::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

        use crate::resolve_remote;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            ws.send(Message::Text(
                json!({
                    "jsonrpc": "2.0",
                    "method": "event",
                    "params": {"type": "gateway.ready", "payload": {}}
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            loop {
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                    if frame["method"] == "client.capabilities" {
                        ws.send(Message::Text(
                            json!({"jsonrpc": "2.0", "id": frame["id"], "result": {}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        break;
                    }
                }
            }
            ws.send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(WS_CLOSE_FORBIDDEN),
                reason: "".into(),
            })))
            .await
            .unwrap();
            let _ = ws.next().await;
        });

        let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
        let mut connection = GatewayClient::connect_with_heartbeat(
            target,
            ClientIdentity::default(),
            Heartbeat::default(),
        )
        .unwrap();
        let notices = connection.take_notices().expect("notices available");
        let (reason, code) = loop {
            let notice = notices
                .recv_timeout(Duration::from_secs(2))
                .expect("close notice before the deadline");
            if let Notice::Closed { reason, code } = notice {
                break (reason, code);
            }
        };
        assert_eq!(code, Some(WS_CLOSE_FORBIDDEN));
        assert!(reason.contains("refused this connection"), "{reason}");
        assert!(reason.contains("(code 4403)"), "{reason}");
        connection.join();
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
    }
}
