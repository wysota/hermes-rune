//! Two independent gateway connections and profile-scoped RPC routing through ConnectionRegistry.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::{
    ClientIdentity, ConnectionRegistry, ProtocolError, resolve_remote, session_list_params,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

async fn read_json(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> Option<Value> {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("mock gateway read timed out")
            .expect("mock socket polled after finish")
            .expect("socket error");
        match message {
            Message::Text(text) => return Some(serde_json::from_str(text.as_str()).unwrap()),
            Message::Close(_) => return None,
            _ => continue,
        }
    }
}

async fn send_json(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    value: Value,
) {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .expect("send frame");
}

async fn handshake(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    capabilities: Value,
) {
    send_json(
        ws,
        json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"type": "gateway.ready", "payload": {}}
        }),
    )
    .await;
    let caps = read_json(ws).await.expect("client.capabilities");
    assert_eq!(caps["method"], "client.capabilities");
    send_json(
        ws,
        json!({"jsonrpc": "2.0", "id": caps["id"], "result": capabilities}),
    )
    .await;
}

async fn reply(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    request: &Value,
    result: Value,
) {
    send_json(
        ws,
        json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_profiles_keep_independent_sockets_and_route_rpcs() {
    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();

    let server_a = tokio::spawn(async move {
        let (stream, _) = listener_a.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": ["approval"]})).await;

        let list = read_json(&mut ws).await.expect("list request");
        assert_eq!(list["method"], "session.list");
        assert_eq!(list["params"]["profile"], "karolina");
        assert_eq!(list["params"]["limit"], 200);
        reply(
            &mut ws,
            &list,
            json!({"sessions": [{"id": "work-1", "title": "Work one"}], "total": 1, "limit": 200, "offset": 0}),
        )
        .await;

        let info = read_json(&mut ws).await.expect("explicit profile request");
        assert_eq!(info["method"], "session.info");
        assert_eq!(info["params"]["profile"], "ops-helper");
        assert_eq!(info["params"]["session_id"], "work-1");
        reply(
            &mut ws,
            &info,
            json!({"connection": "work", "profile": "ops-helper", "session_id": "work-1", "running": false}),
        )
        .await;

        let renamed = read_json(&mut ws).await.expect("request after rekey");
        assert_eq!(renamed["method"], "session.list");
        assert_eq!(renamed["params"]["profile"], "renamed");
        reply(
            &mut ws,
            &renamed,
            json!({"sessions": [{"id": "work-2", "title": "Renamed"}], "total": 1, "limit": 200, "offset": 0}),
        )
        .await;

        while read_json(&mut ws).await.is_some() {}
    });

    let server_b = tokio::spawn(async move {
        let (stream, _) = listener_b.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;

        for _ in 0..2 {
            let list = read_json(&mut ws).await.expect("list request");
            assert_eq!(list["method"], "session.list");
            assert_eq!(list["params"]["profile"], "default");
            reply(
                &mut ws,
                &list,
                json!({"sessions": [{"id": "personal-1", "title": "Personal one"}], "total": 1, "limit": 200, "offset": 0}),
            )
            .await;
        }

        while read_json(&mut ws).await.is_some() {}
    });

    let target_a = resolve_remote(&format!("ws://{addr_a}"), None).unwrap();
    let target_b = resolve_remote(&format!("ws://{addr_b}"), None).unwrap();
    let mut registry = ConnectionRegistry::new();
    assert!(registry.is_empty());

    let info_a = registry
        .connect("work", "karolina", target_a, ClientIdentity::default())
        .unwrap();
    let info_b = registry
        .connect("personal", "", target_b, ClientIdentity::default())
        .unwrap();

    assert_eq!(info_a.key, "work");
    assert_eq!(info_a.profile, "karolina");
    assert_eq!(info_a.instance, 1);
    assert_eq!(info_a.capabilities.server_requests, ["approval"]);
    assert_eq!(info_b.key, "personal");
    assert_eq!(info_b.instance, 2);
    assert_eq!(
        info_b.profile, "default",
        "blank profile normalizes to default"
    );
    assert_eq!(registry.keys(), ["personal", "work"]);
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.info("work").unwrap().host, info_a.host);
    assert!(info_a.origin.is_some());
    assert!(!info_a.local_http_available);
    assert!(!info_a.remote_session);
    assert_eq!(registry.rest_origin("work"), info_a.origin.as_deref());
    assert!(!registry.has_local_http("work"));
    assert!(registry.set_remote_session("work", true));
    assert!(registry.info("work").unwrap().remote_session);
    assert!(!format!("{:?}", registry.info("work").unwrap()).contains("cf-secret"));

    // Both connections are live at the same time and answer concurrently.
    let (work, personal) = std::thread::scope(|scope| {
        let work = scope.spawn(|| {
            registry
                .request("work", "session.list", session_list_params(200))
                .expect("work list")
        });
        let personal = scope.spawn(|| {
            registry
                .request("personal", "session.list", session_list_params(200))
                .expect("personal list")
        });
        (work.join().unwrap(), personal.join().unwrap())
    });
    assert_eq!(work["sessions"][0]["id"], "work-1");
    assert_eq!(personal["sessions"][0]["id"], "personal-1");

    // Explicit profile override stays on the selected connection/socket.
    let explicit = registry
        .request_for_profile(
            "work",
            "ops-helper",
            "session.info",
            json!({"session_id": "work-1"}),
        )
        .unwrap();
    assert_eq!(explicit["connection"], "work");
    assert_eq!(explicit["profile"], "ops-helper");

    // Rekeying keeps the socket alive and updates the profile used by later requests.
    assert!(registry.rekey("work", "work-renamed", "renamed"));
    assert!(!registry.contains("work"));
    assert!(!registry.rekey("missing", "other", "renamed"));
    assert!(
        !registry.rekey("work-renamed", "personal", "collision"),
        "rekey must not overwrite a live connection"
    );
    let renamed_info = registry.info("work-renamed").unwrap();
    assert_eq!(renamed_info.profile, "renamed");
    assert_eq!(
        renamed_info.instance, info_a.instance,
        "rekeying keeps the same socket instance"
    );
    assert_eq!(registry.keys(), ["personal", "work-renamed"]);
    let renamed = registry
        .request("work-renamed", "session.list", session_list_params(200))
        .unwrap();
    assert_eq!(renamed["sessions"][0]["id"], "work-2");

    // Removing one profile closes only its socket; the other keeps serving.
    assert!(registry.remove("work-renamed"));
    assert!(!registry.remove("work-renamed"));
    assert!(!registry.contains("work-renamed"));
    assert_eq!(registry.keys(), ["personal"]);
    let still = registry
        .request("personal", "session.list", session_list_params(200))
        .unwrap();
    assert_eq!(still["sessions"][0]["id"], "personal-1");
    match registry.request("work-renamed", "session.list", json!({})) {
        Err(ProtocolError::Config(message)) => {
            assert!(message.contains("unknown gateway connection"))
        }
        other => panic!("expected unknown connection error, got {other:?}"),
    }

    server_a.await.unwrap();
    registry.clear();
    assert!(registry.is_empty());
    server_b.await.unwrap();
}

#[test]
fn registry_rejects_an_empty_key_before_dialling() {
    let mut registry = ConnectionRegistry::new();
    let target = resolve_remote("ws://127.0.0.1:1", None).unwrap();
    let error = registry
        .connect("  ", "default", target, ClientIdentity::default())
        .unwrap_err();
    assert!(matches!(error, ProtocolError::Config(_)));
    assert_eq!(
        error.to_string(),
        "bad configuration: gateway connection key must not be empty"
    );
    assert!(registry.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn routed_notices_tag_events_and_answer_through_the_originating_connection() {
    use hermes_protocol::Notice;
    use std::collections::HashSet;
    use tokio_tungstenite::tungstenite::protocol::frame::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();

    let server_a = tokio::spawn(async move {
        let (stream, _) = listener_a.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": ["approval"]})).await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.delta", "session_id": "rt-a", "seq": 1, "payload": {"text": "alpha"},
            }}),
        )
        .await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "id": "approval-a", "method": "approval", "params": {
                "session_id": "rt-a", "request_id": "req-a", "command": "echo A", "choices": ["once", "deny"],
            }}),
        )
        .await;
        let answer = read_json(&mut ws).await.expect("answer on socket A");
        assert_eq!(answer["id"], "approval-a");
        assert_eq!(answer["result"]["choice"], "once");
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.complete", "session_id": "rt-a", "seq": 2, "payload": {"text": "alpha done"},
            }}),
        )
        .await;
        let _ = ws
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "done".into(),
            }))
            .await;
    });

    let server_b = tokio::spawn(async move {
        let (stream, _) = listener_b.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": ["approval"]})).await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.delta", "session_id": "rt-b", "seq": 1, "payload": {"text": "beta"},
            }}),
        )
        .await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "id": "approval-b", "method": "approval", "params": {
                "session_id": "rt-b", "request_id": "req-b", "command": "echo B", "choices": ["once", "deny"],
            }}),
        )
        .await;
        let answer = read_json(&mut ws).await.expect("answer on socket B");
        assert_eq!(answer["id"], "approval-b");
        assert_eq!(answer["result"]["choice"], "session");
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.complete", "session_id": "rt-b", "seq": 2, "payload": {"text": "beta done"},
            }}),
        )
        .await;
        let info = read_json(&mut ws).await.expect("info request on B");
        assert_eq!(info["method"], "session.info");
        assert_eq!(info["params"]["profile"], "personal");
        reply(&mut ws, &info, json!({"connection": "personal"})).await;
        while read_json(&mut ws).await.is_some() {}
    });

    let mut registry = ConnectionRegistry::new();
    let routed = registry.route_notices().expect("routing starts once");
    assert!(registry.route_notices().is_none());

    let target_a = resolve_remote(&format!("ws://{addr_a}"), None).unwrap();
    let target_b = resolve_remote(&format!("ws://{addr_b}"), None).unwrap();
    let info_a = registry
        .connect("work", "karolina", target_a, ClientIdentity::default())
        .unwrap();
    let info_b = registry
        .connect("personal", "personal", target_b, ClientIdentity::default())
        .unwrap();
    assert_ne!(info_a.instance, info_b.instance);

    let mut ready = HashSet::new();
    let mut deltas = HashSet::new();
    let mut completed = HashSet::new();
    let mut answered = HashSet::new();
    let mut closed_work = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while ready.len() < 2
        || deltas.len() < 2
        || completed.len() < 2
        || answered.len() < 2
        || !closed_work
    {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let routed = routed
            .recv_timeout(remaining)
            .expect("expected routed notice before deadline");
        let expected_instance = if routed.key == "work" {
            info_a.instance
        } else {
            info_b.instance
        };
        assert_eq!(routed.instance, expected_instance);
        match &routed.notice {
            Notice::Event(event) if event.kind == "gateway.ready" => {
                assert!(ready.insert(routed.key.clone()));
            }
            Notice::Event(event) if event.kind == "message.delta" => {
                assert!(deltas.insert(routed.key.clone()));
                let expected = if routed.key == "work" {
                    ("karolina", "rt-a", "alpha")
                } else {
                    ("personal", "rt-b", "beta")
                };
                assert_eq!(routed.profile, expected.0);
                assert_eq!(event.session_id.as_deref(), Some(expected.1));
                assert_eq!(event.payload["text"], expected.2);
            }
            Notice::Event(event) if event.kind == "message.complete" => {
                assert!(completed.insert(routed.key.clone()));
                assert_eq!(
                    event.session_id.as_deref(),
                    Some(if routed.key == "work" { "rt-a" } else { "rt-b" })
                );
            }
            Notice::ServerRequest { id, method, .. } => {
                assert_eq!(method, "approval");
                assert_eq!(
                    id.as_str(),
                    Some(if routed.key == "work" {
                        "approval-a"
                    } else {
                        "approval-b"
                    })
                );
                assert!(answered.insert(routed.key.clone()));
                let choice = if routed.key == "work" {
                    "once"
                } else {
                    "session"
                };
                registry
                    .answer_routed(&routed, json!({"choice": choice}))
                    .unwrap();
            }
            Notice::Closed { .. } => {
                assert_eq!(routed.key, "work");
                assert_eq!(routed.profile, "karolina");
                closed_work = true;
            }
            other => panic!("unexpected routed notice for {}: {other:?}", routed.key),
        }
    }

    // Registry status tracks the closed socket independently of the surviving one.
    assert_eq!(
        registry.info("work").unwrap().status,
        hermes_protocol::ConnectionStatus::Closed
    );
    assert_eq!(
        registry.info("personal").unwrap().status,
        hermes_protocol::ConnectionStatus::Ready
    );

    // The surviving profile keeps serving requests after the other socket closed.
    let info = registry
        .request(
            "personal",
            "session.info",
            json!({"session_id": "stored-b"}),
        )
        .expect("personal connection remains usable");
    assert_eq!(info["connection"], "personal");
    assert!(
        registry
            .request("work", "session.info", json!({"session_id": "stored-a"}))
            .is_err()
    );

    assert!(registry.remove("work"));
    server_a.await.unwrap();
    assert!(registry.remove("personal"));
    server_b.await.unwrap();
}
