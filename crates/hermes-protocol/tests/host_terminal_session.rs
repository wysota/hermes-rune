//! Host terminal socket client against a mock gateway WebSocket (no real gateway needed).

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::{
    HostTerminalDial, HostTerminalOptions, HostTerminalSession, HostTerminalSessionError,
    ProtocolError, TerminalClose, TerminalEvent, TerminalState, host_terminal_ws_url,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

const WAIT: Duration = Duration::from_secs(10);
const META: &str = "\0HERMES_TERMINAL_META:";

type Server = WebSocketStream<TcpStream>;

/// Starts a mock gateway on a background thread with its own runtime; returns its port.
fn mock_gateway<F, Fut>(script: F) -> (u16, std::thread::JoinHandle<()>)
where
    F: FnOnce(TcpListener) -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = std_listener.local_addr().expect("addr").port();
    std_listener.set_nonblocking(true).expect("nonblocking");
    let handle = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async move {
            let listener = TcpListener::from_std(std_listener).expect("listener");
            script(listener).await;
        });
    });
    (port, handle)
}

/// Accepts one WebSocket and returns the request URI and the subprotocol header it carried.
async fn accept_one(listener: &TcpListener) -> (String, String, Server) {
    let (stream, _) = listener.accept().await.expect("accept");
    let seen = Arc::new(Mutex::new((String::new(), String::new())));
    let captured = seen.clone();
    let ws = accept_hdr_async(stream, move |request: &Request, response: Response| {
        let uri = request.uri().to_string();
        let protocols = request
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        *captured.lock().expect("lock") = (uri, protocols);
        let mut response = response;
        response.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_static("hermes-gateway-v1"),
        );
        Ok::<Response, ErrorResponse>(response)
    })
    .await
    .expect("handshake");
    let (uri, protocols) = seen.lock().expect("lock").clone();
    (uri, protocols, ws)
}

fn dial_for(
    port: u16,
) -> impl FnMut(&HostTerminalOptions) -> Result<HostTerminalDial, ProtocolError> {
    move |options| {
        let url = host_terminal_ws_url(&format!("http://127.0.0.1:{port}"), options)?;
        Ok(HostTerminalDial::new(
            url,
            "tk",
            BTreeMap::new(),
            "127.0.0.1".to_owned(),
        ))
    }
}

fn next_event(session: &HostTerminalSession) -> TerminalEvent {
    session
        .events()
        .expect("events not taken")
        .recv_timeout(WAIT)
        .expect("an event within the wait")
}

fn meta_frame(id: &str) -> Message {
    Message::Text(format!("{META}{{\"terminalId\":\"{id}\",\"shell\":\"bash\",\"cwd\":\"/w\",\"reconnected\":false,\"truncated\":false,\"retentionSeconds\":60}}").into())
}

fn close_frame(code: u16, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    }))
}

fn options() -> HostTerminalOptions {
    HostTerminalOptions {
        cols: 80,
        rows: 24,
        ..HostTerminalOptions::default()
    }
}

fn expect_meta_replay_open(session: &HostTerminalSession) -> String {
    let id = match next_event(session) {
        TerminalEvent::Meta(meta) => meta.terminal_id,
        other => panic!("expected Meta, got {other:?}"),
    };
    assert!(
        matches!(next_event(session), TerminalEvent::Replay(bytes) if bytes.as_bytes().is_empty())
    );
    assert_eq!(
        next_event(session),
        TerminalEvent::State(TerminalState::Open)
    );
    id
}

#[test]
fn live_session_streams_output_sends_input_and_resize_and_closes_with_an_ack() {
    let (port, gateway) = mock_gateway(|listener| async move {
        // Connection 1: the live terminal.
        let (uri, protocols, mut ws) = accept_one(&listener).await;
        assert!(uri.starts_with("/api/host-terminal?"), "{uri}");
        assert!(!uri.contains("action=close"), "{uri}");
        assert!(
            protocols.contains("hermes-gateway-ticket.tk"),
            "{protocols}"
        );
        ws.send(meta_frame("t-1")).await.unwrap();
        ws.send(Message::Binary(Vec::new().into())).await.unwrap();
        ws.send(Message::Text("hi\r\n".into())).await.unwrap();

        let mut got = Vec::new();
        while got.len() < 2 {
            match ws.next().await {
                Some(Ok(message)) => got.push(message),
                _ => break,
            }
        }
        assert!(
            matches!(&got[0], Message::Binary(bytes) if bytes.as_ref() == b"ls\n"),
            "{got:?}"
        );
        assert!(
            matches!(&got[1], Message::Text(text) if text.as_str() == "\x1b[RESIZE:100;30]"),
            "{got:?}"
        );

        // Connection 2: the close action for the same terminal.
        let (uri, _, mut ws) = accept_one(&listener).await;
        assert!(
            uri.contains("attach=t-1") && uri.contains("action=close"),
            "{uri}"
        );
        ws.send(Message::Text(
            r#"{"terminalId":"t-1","closed":true}"#.into(),
        ))
        .await
        .unwrap();
        ws.send(close_frame(1000, "")).await.unwrap();
        while ws.next().await.is_some() {}
    });

    let session = HostTerminalSession::start(options(), dial_for(port)).expect("start");
    assert_eq!(expect_meta_replay_open(&session), "t-1");
    assert_eq!(
        next_event(&session),
        TerminalEvent::Output(hermes_protocol::TerminalBytes::new(b"hi\r\n".to_vec()))
    );

    session.write(b"ls\n".to_vec()).expect("write");
    session.resize(100, 30).expect("resize");
    session.close().expect("close");
    assert_eq!(
        next_event(&session),
        TerminalEvent::Closed(TerminalClose::Normal)
    );
    gateway.join().expect("gateway");
}

#[test]
fn split_utf8_and_empty_probes_reach_the_ui_as_raw_bytes_and_process_exit_is_reported() {
    let (port, gateway) = mock_gateway(|listener| async move {
        let (_, _, mut ws) = accept_one(&listener).await;
        ws.send(meta_frame("t-2")).await.unwrap();
        ws.send(Message::Binary(Vec::new().into())).await.unwrap();
        // The euro sign (E2 82 AC) split across frames, plus an empty liveness probe.
        ws.send(Message::Binary(vec![0xE2, 0x82].into()))
            .await
            .unwrap();
        ws.send(Message::Binary(Vec::new().into())).await.unwrap();
        ws.send(Message::Binary(vec![0xAC].into())).await.unwrap();
        ws.send(close_frame(4410, "Process exited")).await.unwrap();
        while ws.next().await.is_some() {}
    });

    let session = HostTerminalSession::start(options(), dial_for(port)).expect("start");
    expect_meta_replay_open(&session);

    let mut output = Vec::new();
    loop {
        match next_event(&session) {
            TerminalEvent::Output(bytes) => output.extend_from_slice(bytes.as_bytes()),
            TerminalEvent::Exit => break,
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert_eq!(output, "€".as_bytes());
    assert_eq!(
        next_event(&session),
        TerminalEvent::Closed(TerminalClose::ProcessExited)
    );
    gateway.join().expect("gateway");
}

#[test]
fn a_taken_over_session_reports_takeover_without_an_exit() {
    let (port, gateway) = mock_gateway(|listener| async move {
        let (_, _, mut ws) = accept_one(&listener).await;
        ws.send(meta_frame("t-3")).await.unwrap();
        ws.send(Message::Binary(Vec::new().into())).await.unwrap();
        ws.send(close_frame(4409, "taken over")).await.unwrap();
        while ws.next().await.is_some() {}
    });
    let session = HostTerminalSession::start(options(), dial_for(port)).expect("start");
    expect_meta_replay_open(&session);
    assert_eq!(
        next_event(&session),
        TerminalEvent::Closed(TerminalClose::TakenOver)
    );
    gateway.join().expect("gateway");
}

#[test]
fn a_close_without_the_acknowledgement_is_an_error_not_success() {
    let (port, gateway) = mock_gateway(|listener| async move {
        let (_, _, mut ws) = accept_one(&listener).await;
        ws.send(meta_frame("t-4")).await.unwrap();
        ws.send(Message::Binary(Vec::new().into())).await.unwrap();
        while ws.next().await.is_some() {}
        drop(ws);
        let (uri, _, mut close_ws) = accept_one(&listener).await;
        assert!(uri.contains("action=close"), "{uri}");
        // Normal close with no {closed: true} acknowledgement.
        close_ws.send(close_frame(1000, "")).await.unwrap();
        while close_ws.next().await.is_some() {}
    });
    let session = HostTerminalSession::start(options(), dial_for(port)).expect("start");
    expect_meta_replay_open(&session);
    session.close().expect("close");
    assert_eq!(
        next_event(&session),
        TerminalEvent::Error(HostTerminalSessionError::CloseNotConfirmed)
    );
    gateway.join().expect("gateway");
}

#[test]
fn a_non_metadata_first_frame_is_a_protocol_error_that_ends_the_session() {
    let (port, gateway) = mock_gateway(|listener| async move {
        let (_, _, mut ws) = accept_one(&listener).await;
        ws.send(Message::Text("hello, no metadata".into()))
            .await
            .unwrap();
        while ws.next().await.is_some() {}
    });
    let session = HostTerminalSession::start(options(), dial_for(port)).expect("start");
    assert!(matches!(
        next_event(&session),
        TerminalEvent::Error(HostTerminalSessionError::Protocol(_))
    ));
    gateway.join().expect("gateway");
}

#[test]
fn a_refused_dial_surfaces_a_safe_error_without_a_socket() {
    let dial = |_: &HostTerminalOptions| -> Result<HostTerminalDial, ProtocolError> {
        Err(hermes_protocol::HostTerminalError::Unsupported.into())
    };
    let session = HostTerminalSession::start(options(), dial).expect("start");
    match next_event(&session) {
        TerminalEvent::Error(HostTerminalSessionError::Dial(message)) => {
            assert!(!message.contains("://"), "{message}");
        }
        other => panic!("expected a dial error, got {other:?}"),
    }
}

#[test]
fn an_invalid_start_is_refused_before_any_thread_or_dial() {
    let bad = HostTerminalOptions {
        cols: 0,
        rows: 24,
        ..HostTerminalOptions::default()
    };
    let dial = |_: &HostTerminalOptions| -> Result<HostTerminalDial, ProtocolError> {
        panic!("the dial must not run for invalid options")
    };
    assert!(matches!(
        HostTerminalSession::start(bad, dial),
        Err(HostTerminalSessionError::Config(_))
    ));
}
