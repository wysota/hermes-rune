//! Live-socket protocol tests against an in-process mock gateway. These exercise the same
//! WebSocket, JSON-RPC, event and server-request paths as a real Hermes gateway.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::requests::{
    events_since_params, profile_bot_meta_params, profile_create_params, profile_describe_params,
    profile_description_params, profile_mcp_servers_params, profile_model_params,
    profile_set_asset_params, profile_skills_params, profile_soul_params, profile_toolsets_params,
};
use hermes_protocol::{
    ClientIdentity, GatewayClient, Notice, ProfilesConfigureResult, ProfilesCreateResult,
    ProfilesDescribeResult, ProfilesSetAssetResult, ProtocolError, SessionEventsSinceResult,
    SessionResumeResult, SessionRow, flatten_project_sessions, negotiated_server_requests,
    resolve_remote, resolve_remote_with_headers, server_request_answer,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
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
        Notice::Closed { reason, .. } => {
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
            json!({"jsonrpc":"2.0","id":"future-1","method":"future.unknown","params":{"prompt":"Password"}}),
        )
        .await;
        let refusal = read_json(&mut ws).await;
        assert_eq!(refusal["id"], "future-1");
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
        Notice::UnsupportedServerRequest { method } => assert_eq!(method, "future.unknown"),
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

async fn mock_handshake(ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) {
    send_text(
        ws,
        json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"type": "gateway.ready", "payload": {"resumed_handshake": false, "replay_epoch": "epoch-A"}}
        }),
    )
    .await;
    let caps = read_json(ws).await;
    assert_eq!(caps["method"], "client.capabilities");
    send_text(
        ws,
        json!({
            "jsonrpc": "2.0",
            "id": caps["id"],
            "result": {"server_requests": ["approval"], "declines_not_shown": true}
        }),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_after_socket_drop_replays_missed_events_with_profile_scope() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        // First socket: resume, see one live delta, then lose the TCP connection abruptly.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        mock_handshake(&mut ws).await;
        let resume = read_json(&mut ws).await;
        assert_eq!(resume["method"], "session.resume");
        assert_eq!(resume["params"]["session_id"], "stored-1");
        assert!(resume["params"].get("profile").is_none());
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": resume["id"],
                "result": {
                    "session_id": "rt-1",
                    "stored_session_id": "stored-1",
                    "message_count": 1,
                    "messages": [{"role": "user", "text": "Hello"}],
                    "running": true,
                    "execution_generation": 2,
                    "last_sequence": 5,
                    "replay_epoch": "epoch-A",
                    "revision": 3,
                    "prompts": []
                }
            }),
        )
        .await;
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "method": "event",
                "params": {
                    "type": "message.delta",
                    "session_id": "rt-1",
                    "execution_generation": 2,
                    "seq": 6,
                    "replay_epoch": "epoch-A",
                    "payload": {"text": "Hel"}
                }
            }),
        )
        .await;
        drop(ws);

        // Second socket: the client reattaches and asks for the missed tail after seq 5.
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        mock_handshake(&mut ws).await;
        let resume = read_json(&mut ws).await;
        assert_eq!(resume["method"], "session.resume");
        assert_eq!(resume["params"]["profile"], "karolina");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": resume["id"],
                "result": {
                    "session_id": "rt-1",
                    "stored_session_id": "stored-1",
                    "message_count": 1,
                    "messages": [{"role": "user", "text": "Hello"}],
                    "running": true,
                    "execution_generation": 2,
                    "last_sequence": 5,
                    "replay_epoch": "epoch-A",
                    "revision": 3,
                    "prompts": []
                }
            }),
        )
        .await;
        let replay = read_json(&mut ws).await;
        assert_eq!(replay["method"], "session.events.since");
        assert_eq!(replay["params"]["session_id"], "rt-1");
        assert_eq!(replay["params"]["last_seen"], 5);
        assert_eq!(replay["params"]["replay_epoch"], "epoch-A");
        assert_eq!(replay["params"]["profile"], "karolina");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": replay["id"],
                "result": {
                    "events": [
                        {
                            "type": "message.delta",
                            "session_id": "rt-1",
                            "execution_generation": 2,
                            "seq": 6,
                            "replay_epoch": "epoch-A",
                            "payload": {"text": "Hel"}
                        },
                        {
                            "type": "message.delta",
                            "session_id": "rt-1",
                            "execution_generation": 2,
                            "seq": 7,
                            "replay_epoch": "epoch-A",
                            "payload": {"text": "lo"}
                        },
                        {
                            "type": "message.complete",
                            "session_id": "rt-1",
                            "execution_generation": 2,
                            "seq": 8,
                            "replay_epoch": "epoch-A",
                            "payload": {"text": "Hello"}
                        }
                    ],
                    "latest_seq": 8,
                    "truncated": false,
                    "epoch": "epoch-A",
                    "open_requests": []
                }
            }),
        )
        .await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });

    let url = format!("ws://{addr}");
    let first_target = resolve_remote(&url, None).unwrap();
    let mut first = GatewayClient::connect(first_target, ClientIdentity::default()).unwrap();
    let first_notices = first.take_notices().unwrap();
    let first_resume: SessionResumeResult = serde_json::from_value(
        first
            .client
            .request("session.resume", json!({"session_id": "stored-1"}))
            .expect("first resume"),
    )
    .unwrap();
    assert_eq!(first_resume.session_id, "rt-1");
    assert_eq!(first_resume.last_sequence, Some(5));
    assert_eq!(first_resume.replay_epoch.as_deref(), Some("epoch-A"));

    // The live delta arrives, then the socket drops without a clean close handshake.
    let delta = next_matching(
        &first_notices,
        |notice| matches!(notice, Notice::Event(event) if event.kind == "message.delta"),
    );
    match delta {
        Notice::Event(event) => assert_eq!(event.seq, Some(6)),
        _ => unreachable!(),
    }
    let closed = next_matching(&first_notices, |notice| {
        matches!(notice, Notice::Closed { .. })
    });
    assert!(matches!(closed, Notice::Closed { .. }));
    first.join();

    // Reconnect to the same gateway, switch to a named profile, reattach and replay.
    let second_target = resolve_remote(&url, None).unwrap();
    let mut second = GatewayClient::connect(second_target, ClientIdentity::default()).unwrap();
    let second_notices = second.take_notices().unwrap();
    second.client.set_profile(Some("karolina"));
    let resume: SessionResumeResult = serde_json::from_value(
        second
            .client
            .request("session.resume", json!({"session_id": "stored-1"}))
            .expect("reconnect resume"),
    )
    .unwrap();
    assert_eq!(resume.last_sequence, Some(5));
    let replay: SessionEventsSinceResult = serde_json::from_value(
        second
            .client
            .request(
                "session.events.since",
                events_since_params(
                    &resume.session_id,
                    resume.last_sequence,
                    resume.replay_epoch.as_deref(),
                ),
            )
            .expect("events replay"),
    )
    .unwrap();
    assert_eq!(replay.events.len(), 3);
    assert_eq!(replay.latest_seq, 8);
    assert!(!replay.truncated);
    assert_eq!(replay.epoch, "epoch-A");
    let closed = next_matching(&second_notices, |notice| {
        matches!(notice, Notice::Closed { .. })
    });
    assert!(matches!(closed, Notice::Closed { .. }));
    server.await.unwrap();
    second.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_appearance_rpcs_route_to_the_explicit_profile_and_parse() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        mock_handshake(&mut ws).await;

        let configure = read_json(&mut ws).await;
        assert_eq!(configure["method"], "profiles.configure");
        assert_eq!(configure["params"]["profile"], "karolina");
        assert_eq!(configure["params"]["name"], "karolina");
        assert_eq!(
            configure["params"]["ui_meta"]["hermes-bots"],
            json!({"color": "#b0124f", "shape": "orb:77:inv", "imageKind": "shape", "custom": true})
        );
        assert_eq!(
            configure["params"]["ui_meta_expected_revisions"],
            json!({"hermes-bots": 4})
        );
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": configure["id"],
                "result": {
                    "ok": true,
                    "applied": {
                        "ui_meta": true,
                        "ui_meta_revisions": {"hermes-bots": 5}
                    }
                }
            }),
        )
        .await;

        let set_asset = read_json(&mut ws).await;
        assert_eq!(set_asset["method"], "profiles.set_asset");
        assert_eq!(set_asset["params"]["profile"], "karolina");
        assert_eq!(set_asset["params"]["asset"], "avatar");
        assert_eq!(set_asset["params"]["data"], "data:image/png;base64,AA==");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": set_asset["id"],
                "result": {"ok": true, "asset": "avatar", "size": 1}
            }),
        )
        .await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let _notices = connection.take_notices().unwrap();
    connection.client.set_profile(Some("default"));
    let configure: ProfilesConfigureResult = serde_json::from_value(
        connection
            .client
            .request_for_profile(
                "karolina",
                "profiles.configure",
                profile_bot_meta_params(
                    "karolina",
                    json!({
                        "color": "#b0124f",
                        "shape": "orb:77:inv",
                        "imageKind": "shape",
                        "custom": true
                    }),
                    Some(4),
                ),
            )
            .expect("configure succeeds"),
    )
    .unwrap();
    assert!(configure.ok);
    assert_eq!(configure.applied.ui_meta, Some(true));
    assert_eq!(
        configure
            .applied
            .ui_meta_revisions
            .as_ref()
            .and_then(|map| map.get("hermes-bots")),
        Some(&5)
    );

    let asset: ProfilesSetAssetResult = serde_json::from_value(
        connection
            .client
            .request_for_profile(
                "karolina",
                "profiles.set_asset",
                profile_set_asset_params("karolina", "avatar", "data:image/png;base64,AA=="),
            )
            .expect("set_asset succeeds"),
    )
    .unwrap();
    assert!(asset.ok);
    assert_eq!(asset.asset, "avatar");
    assert_eq!(asset.size, 1);
    server.await.unwrap();
    connection.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_management_and_model_pin_rpcs_route_and_parse() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        mock_handshake(&mut ws).await;

        let create = read_json(&mut ws).await;
        assert_eq!(create["method"], "profiles.create");
        assert_eq!(create["params"]["profile"], "default");
        assert_eq!(create["params"]["name"], "scout");
        assert_eq!(create["params"]["clone_from"], "default");
        assert_eq!(create["params"]["soul"], "You are Scout.");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": create["id"],
                "result": {
                    "ok": true,
                    "name": "scout",
                    "path": "/home/agent/.hermes/profiles/scout",
                    "soul_written": false,
                    "model_set": false
                }
            }),
        )
        .await;

        let soul = read_json(&mut ws).await;
        assert_eq!(soul["method"], "profiles.configure");
        assert_eq!(soul["params"]["profile"], "scout");
        assert_eq!(soul["params"]["name"], "scout");
        assert_eq!(soul["params"]["soul"], "Be concise.");
        assert!(soul["params"].get("ui_meta").is_none());
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": soul["id"],
                "result": {"ok": true, "applied": {"soul": true}}
            }),
        )
        .await;

        let model_first = read_json(&mut ws).await;
        assert_eq!(model_first["method"], "profiles.configure");
        assert_eq!(model_first["params"]["profile"], "scout");
        assert_eq!(model_first["params"]["provider"], "anthropic");
        assert_eq!(model_first["params"]["model"], "claude-opus-4.1");
        assert!(
            model_first["params"]
                .get("confirm_expensive_model")
                .is_none()
        );
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": model_first["id"],
                "result": {
                    "ok": true,
                    "confirm_required": true,
                    "confirm_message": "This model is expensive."
                }
            }),
        )
        .await;

        let model_confirmed = read_json(&mut ws).await;
        assert_eq!(model_confirmed["method"], "profiles.configure");
        assert_eq!(model_confirmed["params"]["confirm_expensive_model"], true);
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": model_confirmed["id"],
                "result": {"ok": true, "applied": {"model": true}}
            }),
        )
        .await;

        let description = read_json(&mut ws).await;
        assert_eq!(description["method"], "profiles.configure");
        assert_eq!(description["params"]["profile"], "scout");
        assert_eq!(description["params"]["description"], "Finds sources");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": description["id"],
                "result": {"ok": true, "applied": {"description": true}}
            }),
        )
        .await;

        let skills = read_json(&mut ws).await;
        assert_eq!(skills["method"], "profiles.configure");
        assert_eq!(skills["params"]["profile"], "scout");
        assert_eq!(skills["params"]["disabled_skills"], json!(["browser"]));
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": skills["id"],
                "result": {"ok": true, "applied": {"skills": true}}
            }),
        )
        .await;

        let toolsets = read_json(&mut ws).await;
        assert_eq!(toolsets["method"], "profiles.configure");
        assert_eq!(toolsets["params"]["profile"], "scout");
        assert_eq!(
            toolsets["params"]["enabled_toolsets"],
            json!(["terminal", "files"])
        );
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": toolsets["id"],
                "result": {"ok": true, "applied": {"toolsets": true}}
            }),
        )
        .await;

        let mcp_servers = read_json(&mut ws).await;
        assert_eq!(mcp_servers["method"], "profiles.configure");
        assert_eq!(mcp_servers["params"]["profile"], "scout");
        assert_eq!(
            mcp_servers["params"]["enabled_mcp_servers"],
            json!(["github"])
        );
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": mcp_servers["id"],
                "result": {"ok": true, "applied": {"mcp_servers": true}}
            }),
        )
        .await;

        let describe = read_json(&mut ws).await;
        assert_eq!(describe["method"], "profiles.describe");
        assert_eq!(describe["params"]["profile"], "scout");
        assert_eq!(describe["params"]["name"], "scout");
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "id": describe["id"],
                "result": {
                    "name": "scout",
                    "description": "Scout desc",
                    "soul": "Be concise.",
                    "model": {"provider": "anthropic", "default": "claude-opus-4.1"},
                    "skills": [
                        {"name": "browser", "enabled": false},
                        {"name": "research", "enabled": true}
                    ],
                    "toolsets": [
                        {"name": "terminal", "label": "Terminal", "description": "Run commands",
                         "tool_count": 4, "enabled": true},
                        {"name": "browser", "label": "Browser", "description": "Browse",
                         "tool_count": 6, "enabled": false}
                    ],
                    "toolsets_pinned": true,
                    "mcp_servers": [{"name": "github", "enabled": true, "transport": "stdio"}]
                }
            }),
        )
        .await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let _notices = connection.take_notices().unwrap();
    connection.client.set_profile(Some("default"));

    let created: ProfilesCreateResult = serde_json::from_value(
        connection
            .client
            .request_for_profile(
                "default",
                "profiles.create",
                profile_create_params("scout", Some("default"), Some("You are Scout.")),
            )
            .expect("create succeeds"),
    )
    .unwrap();
    assert!(created.ok);
    assert_eq!(created.name, "scout");
    assert_eq!(created.path, "/home/agent/.hermes/profiles/scout");
    assert!(!created.soul_written);

    let soul = connection
        .client
        .request_for_profile(
            "scout",
            "profiles.configure",
            profile_soul_params("scout", "Be concise."),
        )
        .expect("soul save succeeds");
    let soul: ProfilesConfigureResult = serde_json::from_value(soul).unwrap();
    assert_eq!(soul.applied.soul, Some(true));

    let first: ProfilesConfigureResult = serde_json::from_value(
        connection
            .client
            .request_for_profile(
                "scout",
                "profiles.configure",
                profile_model_params("scout", "anthropic", "claude-opus-4.1", false),
            )
            .expect("first model pin answers confirmation"),
    )
    .unwrap();
    assert_eq!(first.confirm_required, Some(true));
    assert_eq!(
        first.confirm_message.as_deref(),
        Some("This model is expensive.")
    );
    assert_eq!(first.applied.model, None);

    let confirmed: ProfilesConfigureResult = serde_json::from_value(
        connection
            .client
            .request_for_profile(
                "scout",
                "profiles.configure",
                profile_model_params("scout", "anthropic", "claude-opus-4.1", true),
            )
            .expect("confirmed model pin succeeds"),
    )
    .unwrap();
    assert_eq!(confirmed.applied.model, Some(true));

    let description = connection
        .client
        .request_for_profile(
            "scout",
            "profiles.configure",
            profile_description_params("scout", "Finds sources"),
        )
        .expect("description save succeeds");
    let description: ProfilesConfigureResult = serde_json::from_value(description).unwrap();
    assert_eq!(description.applied.description, Some(true));

    let skills = connection
        .client
        .request_for_profile(
            "scout",
            "profiles.configure",
            profile_skills_params("scout", &["browser".to_owned()]),
        )
        .expect("skills save succeeds");
    let skills: ProfilesConfigureResult = serde_json::from_value(skills).unwrap();
    assert_eq!(skills.applied.skills, Some(true));

    let toolsets = connection
        .client
        .request_for_profile(
            "scout",
            "profiles.configure",
            profile_toolsets_params("scout", &["terminal".to_owned(), "files".to_owned()]),
        )
        .expect("toolsets save succeeds");
    let toolsets: ProfilesConfigureResult = serde_json::from_value(toolsets).unwrap();
    assert_eq!(toolsets.applied.toolsets, Some(true));

    let mcp_servers = connection
        .client
        .request_for_profile(
            "scout",
            "profiles.configure",
            profile_mcp_servers_params("scout", &["github".to_owned()]),
        )
        .expect("mcp save succeeds");
    let mcp_servers: ProfilesConfigureResult = serde_json::from_value(mcp_servers).unwrap();
    assert_eq!(mcp_servers.applied.mcp_servers, Some(true));

    let described: ProfilesDescribeResult = serde_json::from_value(
        connection
            .client
            .request_for_profile(
                "scout",
                "profiles.describe",
                profile_describe_params("scout"),
            )
            .expect("describe succeeds"),
    )
    .unwrap();
    assert_eq!(described.name, "scout");
    assert_eq!(described.description, "Scout desc");
    assert_eq!(described.soul, "Be concise.");
    assert_eq!(described.model.provider, "anthropic");
    assert_eq!(described.model.default, "claude-opus-4.1");
    assert_eq!(described.skills.len(), 2);
    assert!(!described.skills[0].enabled);
    assert!(described.skills[1].enabled);
    assert_eq!(described.toolsets.len(), 2);
    assert_eq!(described.toolsets[0].label, "Terminal");
    assert_eq!(described.toolsets[0].tool_count, 4);
    assert!(described.toolsets_pinned);
    assert_eq!(described.mcp_servers[0].name, "github");
    assert_eq!(described.mcp_servers[0].transport, "stdio");
    server.await.unwrap();
    connection.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_close_code_survives_in_the_closed_notice() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        mock_handshake(&mut ws).await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Library(hermes_protocol::WS_CLOSE_GATEWAY_UNAVAILABLE),
                reason: "gateway unavailable".into(),
            }))
            .await;
    });
    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let notices = connection.take_notices().unwrap();
    let closed = next_matching(&notices, |notice| matches!(notice, Notice::Closed { .. }));
    match closed {
        Notice::Closed { reason, code } => {
            assert_eq!(code, Some(4513));
            assert!(reason.contains("4513"));
            assert!(reason.contains("gateway unavailable"));
            assert!(hermes_protocol::is_relay_gateway_close_code(code));
        }
        _ => unreachable!(),
    }
    server.await.unwrap();
    connection.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_headers_reach_the_websocket_upgrade_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, |request: &Request, response: Response| {
            assert_eq!(
                request
                    .headers()
                    .get("cf-access-client-id")
                    .and_then(|value| value.to_str().ok()),
                Some("cf-id")
            );
            assert_eq!(
                request
                    .headers()
                    .get("x-proxy-token")
                    .and_then(|value| value.to_str().ok()),
                Some("proxy-secret")
            );
            Ok(response)
        })
        .await
        .unwrap();
        mock_handshake(&mut ws).await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });
    let target = resolve_remote_with_headers(
        &format!("ws://{addr}"),
        None,
        [
            ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
            ("X-Proxy-Token".to_owned(), "proxy-secret".to_owned()),
        ],
    )
    .expect("target with headers");
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let notices = connection.take_notices().unwrap();
    let _closed = next_matching(&notices, |notice| matches!(notice, Notice::Closed { .. }));
    server.await.unwrap();
    connection.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn supported_extension_server_requests_route_to_ui_and_answer() {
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
        assert_eq!(caps["method"], "client.capabilities");
        assert_eq!(caps["params"]["server_requests"], true);
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":caps["id"],"result":{
                "server_requests":["secret","plugin.request","future.unknown"],
                "declines_not_shown":true
            }}),
        )
        .await;

        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":"secret-1","method":"secret","params":{
                "session_id":"rt-1","env_var":"API_KEY","prompt":"Paste your API key"
            }}),
        )
        .await;
        let secret_answer = read_json(&mut ws).await;
        assert_eq!(secret_answer["id"], "secret-1");
        assert_eq!(secret_answer["result"], json!({"value":"key-value"}));

        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":"plugin-1","method":"plugin.request","params":{
                "session_id":"rt-1","plugin":"weather","name":"forecast","payload":{"city":"Gdansk"}
            }}),
        )
        .await;
        let plugin_answer = read_json(&mut ws).await;
        assert_eq!(plugin_answer["id"], "plugin-1");
        assert_eq!(
            plugin_answer["result"],
            json!({"ok":true,"value":{"temperature":21}})
        );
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
    assert_eq!(
        negotiated_server_requests(&connection.capabilities),
        ["plugin.request", "secret"]
    );
    assert!(connection.supports_server_request("secret"));
    assert!(connection.supports_server_request("plugin.request"));
    assert!(!connection.supports_server_request("future.unknown"));

    let secret = next_matching(
        &notices,
        |notice| matches!(notice, Notice::ServerRequest { method, .. } if method == "secret"),
    );
    let Notice::ServerRequest { id, method, .. } = secret else {
        unreachable!()
    };
    assert_eq!(id, json!("secret-1"));
    connection
        .client
        .respond(id, server_request_answer(&method, "key-value", false))
        .unwrap();

    let plugin = next_matching(
        &notices,
        |notice| matches!(notice, Notice::ServerRequest { method, .. } if method == "plugin.request"),
    );
    let Notice::ServerRequest { id, method, .. } = plugin else {
        unreachable!()
    };
    assert_eq!(id, json!("plugin-1"));
    connection
        .client
        .respond(
            id,
            server_request_answer(&method, r#"{"temperature":21}"#, false),
        )
        .unwrap();

    let closed = next_matching(&notices, |notice| matches!(notice, Notice::Closed { .. }));
    assert!(matches!(closed, Notice::Closed { .. }));
    server.await.unwrap();
    connection.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn respond_after_socket_close_returns_disconnected() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        send_text(
            &mut ws,
            json!({
                "jsonrpc": "2.0",
                "method": "event",
                "params": {"type": "gateway.ready", "payload": {}}
            }),
        )
        .await;
        let caps = read_json(&mut ws).await;
        assert_eq!(caps["method"], "client.capabilities");
        send_text(
            &mut ws,
            json!({"jsonrpc": "2.0", "id": caps["id"], "result": {"server_requests": []}}),
        )
        .await;
        drop(ws);
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let notices = connection.take_notices().unwrap();
    let closed = next_matching(&notices, |notice| matches!(notice, Notice::Closed { .. }));
    assert!(matches!(closed, Notice::Closed { .. }));
    let result = connection
        .client
        .respond(json!("req-1"), json!({"value": "x"}));
    assert!(
        matches!(result, Err(ProtocolError::Disconnected(_))),
        "responding on a closed socket must fail with Disconnected, got {result:?}"
    );
    server.await.unwrap();
    connection.join();
}
