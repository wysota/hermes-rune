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
    assert_eq!(info_a.capabilities.server_requests, ["approval"]);
    assert_eq!(info_b.key, "personal");
    assert_eq!(
        info_b.profile, "default",
        "blank profile normalizes to default"
    );
    assert_eq!(registry.keys(), ["personal", "work"]);
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.info("work").unwrap().host, info_a.host);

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

    // Removing one profile closes only its socket; the other keeps serving.
    assert!(registry.remove("work"));
    assert!(!registry.remove("work"));
    assert!(!registry.contains("work"));
    assert_eq!(registry.keys(), ["personal"]);
    let still = registry
        .request("personal", "session.list", session_list_params(200))
        .unwrap();
    assert_eq!(still["sessions"][0]["id"], "personal-1");
    match registry.request("work", "session.list", json!({})) {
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
