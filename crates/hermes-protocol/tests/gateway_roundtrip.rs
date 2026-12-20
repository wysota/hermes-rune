//! Live-socket protocol tests against an in-process mock gateway. These exercise the same
//! WebSocket, JSON-RPC, event and server-request paths as a real Hermes gateway.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::{
    ClientIdentity, GatewayClient, Notice, ProtocolError, SessionRow, flatten_project_sessions,
    resolve_remote,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

async fn read_json(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("gateway read timed out")
            .expect("socket ended")
            .expect("socket error");
        if let Message::Text(text) = message {
            return serde_json::from_str(text.as_str()).expect("valid JSON frame");
        }
    }
}

async fn send_text(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    value: Value,
) {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .expect("send frame");
}

fn next_matching(notices: &Receiver<Notice>, mut predicate: impl FnMut(&Notice) -> bool) -> Notice {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let notice = notices
            .recv_timeout(remaining)
            .expect("expected a gateway notice before the deadline");
        if predicate(&notice) {
            return notice;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_roundtrip_handshake_events_server_request_and_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();

        // 1. Ready event arrives before the client's first request.
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "method": "event",
                "params": {"type": "gateway.ready", "payload": {"resumed_handshake": false}}
            }),
        )
        .await;

        // 2. Client capabilities handshake.
        let caps = read_json(&mut ws).await;
        assert_eq!(caps["method"], "client.capabilities");
        assert_eq!(caps["params"]["server_requests"], true);
        assert_eq!(caps["params"]["client"]["name"], "hermes-rune-spike");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": caps["id"],
                "result": {"server_requests": ["approval", "clarify"], "declines_not_shown": true}
            }),
        )
        .await;

        // 3. A streaming delta races with a client RPC.
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "method": "event",
                "params": {
                    "type": "message.delta",
                    "session_id": "runtime-1",
                    "seq": 1,
                    "payload": {"text": "Hel"}
                }
            }),
        )
        .await;

        let request = read_json(&mut ws).await;
        assert_eq!(request["method"], "projects.tree");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {"projects": [{
                    "id": "p", "label": "Home",
                    "previewSessions": [
                        {"id": "stored-1", "title": "First", "last_active": 2.0},
                        {"id": "stored-2", "title": "Second", "last_active": 1.0}
                    ]
                }]}
            }),
        )
        .await;

        // 4. Server→client approval request; the client must answer with the real RPC id.
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": "approval-7",
                "method": "approval",
                "params": {
                    "session_id": "runtime-1",
                    "request_id": "req-1",
                    "command": "rm -rf build",
                    "choices": ["once", "session", "deny"]
                }
            }),
        )
        .await;
        let answer = read_json(&mut ws).await;
        assert_eq!(answer["id"], "approval-7");
        assert_eq!(answer["result"]["choice"], "once");
        assert!(answer.get("error").is_none());

        // 5. Ordinary close.
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "bye".into(),
            }))
            .await;
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    assert!(
        connection
            .capabilities
            .server_requests
            .contains(&"approval".to_owned())
    );
    let notices = connection.take_notices().expect("notices available once");
    assert!(connection.take_notices().is_none());

    // First notice is the ready event itself, emitted once the handshake completes.
    match notices.recv_timeout(Duration::from_secs(5)).unwrap() {
        Notice::Event(event) => assert_eq!(event.kind, "gateway.ready"),
        other => panic!("expected gateway.ready, got {other:?}"),
    }

    let tree = connection
        .client
        .request("projects.tree", json!({}))
        .expect("projects.tree succeeds");
    let tree: hermes_protocol::model::ProjectsTreeResult = serde_json::from_value(tree).unwrap();
    let rows: Vec<SessionRow> = flatten_project_sessions(&tree, 10);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "stored-1");

    let delta = next_matching(
        &notices,
        |notice| matches!(notice, Notice::Event(event) if event.kind == "message.delta"),
    );
    match delta {
        Notice::Event(event) => {
            assert_eq!(event.session_id.as_deref(), Some("runtime-1"));
            assert_eq!(event.payload["text"], "Hel");
        }
        _ => unreachable!(),
    }

    let request = next_matching(&notices, |notice| {
        matches!(notice, Notice::ServerRequest { .. })
    });
    match request {
        Notice::ServerRequest { id, method, params } => {
            assert_eq!(id, json!("approval-7"));
            assert_eq!(method, "approval");
            let approval = hermes_protocol::ApprovalRequest::from_params(&params).unwrap();
            assert_eq!(approval.command, "rm -rf build");
            assert_eq!(approval.offered_choices(), ["once", "session", "deny"]);
            connection
                .client
                .respond(id, json!({"choice": "once"}))
                .unwrap();
        }
        _ => unreachable!(),
    }

    let closed = next_matching(&notices, |notice| matches!(notice, Notice::Closed { .. }));
    match closed {
        Notice::Closed { reason } => {
            assert!(reason.contains("1000"), "unexpected reason: {reason}")
        }
        _ => unreachable!(),
    }
    assert!(
        connection
            .client
            .request("projects.tree", json!({}))
            .is_err()
    );
    server.await.unwrap();
    connection.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_server_requests_are_refused_so_the_gateway_never_hangs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready","payload":{}}}),
        )
        .await;
        let caps = read_json(&mut ws).await;
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":caps["id"],"result":{"server_requests":["approval"]}}),
        )
        .await;
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":"sudo-1","method":"sudo","params":{"prompt":"Password"}}),
        )
        .await;
        let refusal = read_json(&mut ws).await;
        assert_eq!(refusal["id"], "sudo-1");
        assert_eq!(refusal["error"]["code"], -32601);
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let notices = connection.take_notices().unwrap();
    let unsupported = next_matching(&notices, |notice| {
        matches!(notice, Notice::UnsupportedServerRequest { .. })
    });
    match unsupported {
        Notice::UnsupportedServerRequest { method } => assert_eq!(method, "sudo"),
        _ => unreachable!(),
    }
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_socket_closed_before_ready_reports_a_handshake_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "Nope".into(),
            }))
            .await;
    });
    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let error = match GatewayClient::connect(target, ClientIdentity::default()) {
        Ok(_) => panic!("connection should fail"),
        Err(error) => error,
    };
    match error {
        ProtocolError::Handshake(reason) => {
            assert!(reason.contains("Nope"), "unexpected: {reason}")
        }
        other => panic!("expected handshake error, got {other:?}"),
    }
    server.await.unwrap();
}
