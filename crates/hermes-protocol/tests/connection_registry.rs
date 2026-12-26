//! Two independent gateway connections and profile-scoped RPC routing through ConnectionRegistry.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::{
    ClientIdentity, ConnectionRegistry, Endpoint, ProtocolError, resolve_remote,
    session_list_params,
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
    assert_eq!(registry.rest_origin("work"), info_a.origin);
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

type RecordedHttpRequest = (String, String, String);
type ProfileHttpMock = (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<RecordedHttpRequest>>>,
    std::thread::JoinHandle<()>,
);

fn spawn_profile_http_mock(
    marker: &'static str,
    media_data_url: &'static str,
    expected_requests: usize,
) -> ProfileHttpMock {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener as StdListener;
    use std::sync::{Arc, Mutex};

    let listener = StdListener::bind("127.0.0.1:0").expect("bind http mock");
    let addr = listener.local_addr().expect("http mock addr");
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_for_thread = recorded.clone();
    let handle = std::thread::spawn(move || {
        for _ in 0..expected_requests {
            let (mut stream, _) = listener.accept().expect("accept http");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("http timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("request line");
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or("").to_owned();
            let path = parts.next().unwrap_or("").to_owned();
            let mut headers = Vec::new();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).expect("header");
                if header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
                }
            }
            let length: usize = headers
                .iter()
                .find(|(name, _)| name == "content-length")
                .and_then(|(_, value)| value.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; length];
            if length > 0 {
                reader.read_exact(&mut body).expect("read body");
            }
            let header_map = headers
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("&");
            recorded_for_thread
                .lock()
                .expect("lock")
                .push((method, path.clone(), header_map));

            let payload = if path.starts_with("/api/sessions/search") {
                json!({"results": [{"id": format!("{marker}-hit"), "title": marker}]})
            } else if path.starts_with("/api/sessions?") {
                json!({"sessions": [{"id": format!("{marker}-session"), "title": marker}], "total": 1, "limit": 40, "offset": 0})
            } else if path.starts_with("/api/fs/read-data-url") {
                json!({"data_url": media_data_url})
            } else {
                json!({"marker": marker, "path": path})
            }
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
        }
    });
    (format!("http://{addr}"), recorded, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn profile_routes_run_sessions_search_rest_and_media_per_key_without_mixing() {
    use hermes_protocol::{Endpoint, OAuthTokens, oauth_session_from_tokens_with_headers};
    use std::collections::BTreeMap;

    let (http_a, requests_a, http_a_thread) =
        spawn_profile_http_mock("work", "data:image/png;base64,AQID", 4);
    let (http_b, requests_b, http_b_thread) =
        spawn_profile_http_mock("personal", "data:image/png;base64,BAUG", 4);

    async fn ws_gateway() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();
            handshake(&mut ws, json!({"server_requests": []})).await;
            while read_json(&mut ws).await.is_some() {}
        });
        (format!("ws://{addr}"), task)
    }
    let (ws_a, ws_a_task) = ws_gateway().await;
    let (ws_b, ws_b_task) = ws_gateway().await;

    let requests_a_check = requests_a.clone();
    let requests_b_check = requests_b.clone();
    let blocking = tokio::task::spawn_blocking(move || {
        let mut registry = ConnectionRegistry::new();
        registry
            .connect(
                "work",
                "work",
                resolve_remote(&ws_a, None).unwrap(),
                ClientIdentity::default(),
            )
            .unwrap();
        registry
            .connect(
                "personal",
                "personal",
                resolve_remote(&ws_b, None).unwrap(),
                ClientIdentity::default(),
            )
            .unwrap();

        let session_a = oauth_session_from_tokens_with_headers(
            &http_a,
            OAuthTokens {
                access_token: "access-secret-a".to_owned(),
                refresh_token: "refresh-secret-a".to_owned(),
                expires_at: 4_102_444_800.0,
                provider: "nous".to_owned(),
                user_id: "user-a".to_owned(),
                login_id: "login-a".to_owned(),
            },
            [("X-Conn-Secret".to_owned(), "header-secret-a".to_owned())],
        )
        .unwrap();
        assert!(registry.set_route(
            "work",
            Endpoint::RemoteSignIn {
                session: std::sync::Arc::new(session_a),
            },
            None,
        ));
        let mut headers_b = BTreeMap::new();
        headers_b.insert("X-Conn-Secret".to_owned(), "header-secret-b".to_owned());
        assert!(registry.set_route(
            "personal",
            Endpoint::Remote {
                url: http_b.clone(),
                token: Some("token-secret-b".to_owned()),
                headers: headers_b,
            },
            None,
        ));
        assert!(!registry.set_route(
            "missing",
            Endpoint::Remote {
                url: http_b.clone(),
                token: None,
                headers: BTreeMap::new(),
            },
            None
        ));

        assert_eq!(
            registry.info("work").unwrap().origin.as_deref(),
            Some(http_a.as_str())
        );
        assert!(registry.info("work").unwrap().remote_session);
        assert_eq!(
            registry.info("personal").unwrap().origin.as_deref(),
            Some(http_b.as_str())
        );
        assert!(!registry.info("personal").unwrap().remote_session);
        assert!(registry.remote_session("work").is_some());
        assert!(registry.remote_session("personal").is_none());

        // Debug output never leaks tokens, headers or session credentials.
        for text in [
            format!("{:?}", registry.route("work").unwrap()),
            format!("{:?}", registry.route("personal").unwrap()),
            format!("{:?}", registry.info("work").unwrap()),
            format!("{:?}", registry.info("personal").unwrap()),
            format!("{:?}", registry.remote_session("work").unwrap()),
        ] {
            for secret in [
                "access-secret-a",
                "refresh-secret-a",
                "header-secret-a",
                "header-secret-b",
                "token-secret-b",
            ] {
                assert!(!text.contains(secret), "Debug leaked {secret}: {text}");
            }
        }

        // REST, session list, search and media all route by key to the right mock origin.
        let config_a = registry
            .profile_rest("work", None, "GET", "/api/config?profile=work", None)
            .unwrap();
        assert_eq!(config_a["marker"], "work");
        let config_b = registry
            .profile_rest(
                "personal",
                Some("/home/u/.hermes"),
                "GET",
                "/api/config?profile=personal",
                None,
            )
            .unwrap();
        assert_eq!(config_b["marker"], "personal");

        let list_a = registry
            .list_sessions_for_profile("work", None, 40, 0, Some("work"))
            .unwrap();
        assert_eq!(list_a.sessions[0].id, "work-session");
        let list_b = registry
            .list_sessions_for_profile("personal", Some("/home/u/.hermes"), 40, 0, Some("personal"))
            .unwrap();
        assert_eq!(list_b.sessions[0].id, "personal-session");

        let search_a = registry
            .search_sessions_for_profile("work", None, "deploy", 20, Some("work"))
            .unwrap();
        assert_eq!(search_a.results[0].id, "work-hit");
        let search_b = registry
            .search_sessions_for_profile(
                "personal",
                Some("/home/u/.hermes"),
                "deploy",
                20,
                Some("personal"),
            )
            .unwrap();
        assert_eq!(search_b.results[0].id, "personal-hit");

        let media_a = registry
            .read_media("work", "/tmp/a.png", Some("work-session"), Some("work"))
            .unwrap();
        assert_eq!(media_a, vec![1, 2, 3]);
        let media_b = registry
            .read_media(
                "personal",
                "/tmp/b.png",
                Some("personal-session"),
                Some("personal"),
            )
            .unwrap();
        assert_eq!(media_b, vec![4, 5, 6]);

        assert!(
            registry
                .profile_rest("missing", None, "GET", "/api/config", None)
                .is_err()
        );

        let recorded_a = requests_a_check.lock().expect("lock").clone();
        let recorded_b = requests_b_check.lock().expect("lock").clone();
        assert_eq!(recorded_a.len(), 4);
        assert_eq!(recorded_b.len(), 4);
        assert!(
            recorded_a
                .iter()
                .all(|(_, path, _)| !path.contains("personal"))
        );
        assert!(recorded_b.iter().all(|(_, path, _)| !path.contains("work")));
        assert!(
            recorded_a
                .iter()
                .all(|(_, _, headers)| headers.contains("header-secret-a")
                    && headers.contains("access-secret-a")
                    && !headers.contains("header-secret-b")
                    && !headers.contains("token-secret-b"))
        );
        assert!(
            recorded_b
                .iter()
                .all(|(_, _, headers)| headers.contains("header-secret-b")
                    && headers.contains("token-secret-b")
                    && !headers.contains("header-secret-a")
                    && !headers.contains("access-secret-a"))
        );

        let saved = registry.endpoint_for("work").expect("route endpoint");
        assert!(matches!(saved, Endpoint::RemoteSignIn { .. }));
        assert!(registry.remove("work"));
        assert!(
            matches!(
                registry.endpoint_for("work"),
                Some(Endpoint::RemoteSignIn { .. })
            ),
            "disconnect must retain the route/session reference for reconnect"
        );
        assert!(registry.remove("personal"));
        // Drop the registry (and its in-memory remote session) off the async runtime.
        drop(registry);
    });
    blocking.await.unwrap();

    ws_a_task.await.unwrap();
    ws_b_task.await.unwrap();
    http_a_thread.join().unwrap();
    http_b_thread.join().unwrap();
}

#[test]
fn supervision_backoff_is_capped_and_jittered() {
    use hermes_protocol::SupervisionPolicy;
    use std::time::Duration;

    let policy = SupervisionPolicy {
        auto_reconnect: true,
        max_attempts: 4,
        base_delay_ms: 100,
        max_delay_ms: 250,
    };
    let first = policy.delay(1, 42);
    let second = policy.delay(2, 42);
    let capped = policy.delay(8, 42);
    assert!(first >= Duration::from_millis(100) && first <= Duration::from_millis(151));
    assert!(second >= Duration::from_millis(200) && second <= Duration::from_millis(251));
    assert!(capped <= Duration::from_millis(301));
    assert!(second > first);
    assert_ne!(
        policy.delay(1, 42),
        policy.delay(1, 43),
        "different seeds must jitter reconnect delays"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn supervisor_reconnects_one_restarted_profile_without_disturbing_the_other() {
    use hermes_protocol::{ConnectionStatus, Endpoint, Notice, SupervisionPolicy};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();
    let accepts_a = std::sync::Arc::new(AtomicUsize::new(0));

    let accepts_a_server = accepts_a.clone();
    let server_a = tokio::spawn(async move {
        // First socket: ready, one event, then drop to simulate a gateway crash/restart.
        let (stream, _) = listener_a.accept().await.unwrap();
        accepts_a_server.fetch_add(1, Ordering::SeqCst);
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.delta", "session_id": "rt-a", "seq": 1, "payload": {"text": "a-first"},
            }}),
        )
        .await;
        drop(ws);

        // Second socket: restart succeeds after a small delay so Connecting is observable.
        let (stream, _) = listener_a.accept().await.unwrap();
        accepts_a_server.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.delta", "session_id": "rt-a", "seq": 2, "payload": {"text": "a-restarted"},
            }}),
        )
        .await;
        while let Some(request) = read_json(&mut ws).await {
            if request["method"] == "session.info" {
                reply(&mut ws, &request, json!({"connection": "A-restarted"})).await;
            }
        }
    });

    let server_b = tokio::spawn(async move {
        let (stream, _) = listener_b.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        send_json(
            &mut ws,
            json!({"jsonrpc": "2.0", "method": "event", "params": {
                "type": "message.delta", "session_id": "rt-b", "seq": 1, "payload": {"text": "b-stays"},
            }}),
        )
        .await;
        while let Some(request) = read_json(&mut ws).await {
            if request["method"] == "session.info" {
                reply(&mut ws, &request, json!({"connection": "B-alive"})).await;
            }
        }
    });

    let mut registry = ConnectionRegistry::new();
    let routed = registry.route_notices().expect("routing enabled");
    let ws_a = format!("ws://{addr_a}");
    let ws_b = format!("ws://{addr_b}");
    let work_info = registry
        .connect(
            "work",
            "work-profile",
            resolve_remote(&ws_a, None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
    let personal_info = registry
        .connect(
            "personal",
            "personal-profile",
            resolve_remote(&ws_b, None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
    assert_eq!(work_info.status, ConnectionStatus::Ready);
    assert_eq!(personal_info.status, ConnectionStatus::Ready);
    assert_ne!(work_info.instance, personal_info.instance);

    let mut headers = BTreeMap::new();
    headers.insert("X-Conn-Secret".to_owned(), "super-secret-header".to_owned());
    assert!(registry.set_route(
        "work",
        Endpoint::Remote {
            url: ws_a.clone(),
            token: Some("super-secret-token".to_owned()),
            headers,
        },
        None,
    ));
    assert!(registry.set_supervision(
        "work",
        SupervisionPolicy {
            auto_reconnect: true,
            max_attempts: 3,
            base_delay_ms: 40,
            max_delay_ms: 120,
        }
    ));

    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    let mut closed_seen = false;
    let mut connecting_seen = false;
    let mut reconnected = false;
    let mut personal_answered_while_work_down = false;
    while std::time::Instant::now() < deadline {
        let work = registry.info("work").unwrap();
        let personal = registry.info("personal").unwrap();
        assert_eq!(personal.status, ConnectionStatus::Ready);
        match work.status {
            ConnectionStatus::Closed => closed_seen = true,
            ConnectionStatus::Connecting => connecting_seen = true,
            ConnectionStatus::Error => panic!("unexpected work error: {:?}", work.last_error),
            _ => {}
        }
        if work.status == ConnectionStatus::Ready && work.instance != work_info.instance {
            reconnected = true;
            break;
        }
        if work.status != ConnectionStatus::Ready && !personal_answered_while_work_down {
            let answer = registry
                .request("personal", "session.info", json!({"session_id": "rt-b"}))
                .expect("personal keeps serving RPC while work reconnects");
            assert_eq!(answer["connection"], "B-alive");
            personal_answered_while_work_down = true;
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    assert!(
        closed_seen,
        "work entry should report Closed after socket drop"
    );
    assert!(
        connecting_seen,
        "work entry should report Connecting during retry"
    );
    assert!(reconnected, "work entry should automatically reconnect");
    assert!(personal_answered_while_work_down);
    assert_eq!(accepts_a.load(Ordering::SeqCst), 2);

    let new_work = registry.info("work").unwrap();
    assert_eq!(new_work.status, ConnectionStatus::Ready);
    assert_eq!(new_work.profile, "work-profile");
    assert_eq!(new_work.host, work_info.host);
    assert_ne!(new_work.instance, work_info.instance);
    assert_ne!(new_work.instance, personal_info.instance);
    assert_eq!(
        registry.info("personal").unwrap().instance,
        personal_info.instance,
        "the surviving entry keeps its socket/instance"
    );
    let work_answer = registry
        .request("work", "session.info", json!({"session_id": "rt-a"}))
        .unwrap();
    assert_eq!(work_answer["connection"], "A-restarted");
    let personal_answer = registry
        .request("personal", "session.info", json!({"session_id": "rt-b"}))
        .unwrap();
    assert_eq!(personal_answer["connection"], "B-alive");

    // Routed notices from the old instance stay tagged old; the restarted socket uses the new
    // instance and keeps its profile; no credentials appear in Debug.
    let mut first_seen = false;
    let mut restarted_seen = false;
    let mut personal_event_seen = false;
    let notice_deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !(first_seen && restarted_seen && personal_event_seen) {
        let remaining = notice_deadline.saturating_duration_since(std::time::Instant::now());
        let routed = routed
            .recv_timeout(remaining)
            .expect("expected routed notices");
        match &routed.notice {
            Notice::Event(event) if event.kind == "message.delta" => {
                let text = event.payload["text"].as_str().unwrap_or("");
                if text == "a-first" {
                    assert_eq!(routed.key, "work");
                    assert_eq!(routed.instance, work_info.instance);
                    assert_eq!(routed.profile, "work-profile");
                    first_seen = true;
                } else if text == "a-restarted" {
                    assert_eq!(routed.key, "work");
                    assert_eq!(routed.instance, new_work.instance);
                    assert_eq!(routed.profile, "work-profile");
                    restarted_seen = true;
                } else if text == "b-stays" {
                    assert_eq!(routed.key, "personal");
                    assert_eq!(routed.instance, personal_info.instance);
                    assert_eq!(routed.profile, "personal-profile");
                    personal_event_seen = true;
                }
            }
            _ => {}
        }
    }
    let debug = format!("{:?}", registry.info("work").unwrap());
    for secret in ["super-secret-token", "super-secret-header"] {
        assert!(
            !debug.contains(secret),
            "ConnectionInfo Debug leaked {secret}: {debug}"
        );
    }

    assert!(registry.remove("work"));
    assert!(registry.remove("personal"));
    server_a.await.unwrap();
    server_b.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn supervisor_reports_safe_error_and_stops_retrying_on_remove() {
    use hermes_protocol::{ConnectionStatus, Endpoint, SupervisionPolicy};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Entry that can never reconnect: listener accepts once, then closes its port.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        drop(ws);
        drop(listener);
    });
    let mut registry = ConnectionRegistry::new();
    registry
        .connect(
            "flaky",
            "flaky-profile",
            resolve_remote(&format!("ws://{addr}"), None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
    let mut secret_headers = BTreeMap::new();
    secret_headers.insert("X-Secret".to_owned(), "flaky-secret-header".to_owned());
    assert!(registry.set_route(
        "flaky",
        Endpoint::Remote {
            url: format!("ws://{addr}"),
            token: Some("flaky-secret-token".to_owned()),
            headers: secret_headers,
        },
        None,
    ));
    assert!(registry.set_supervision(
        "flaky",
        SupervisionPolicy {
            auto_reconnect: true,
            max_attempts: 1,
            base_delay_ms: 20,
            max_delay_ms: 20,
        }
    ));
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    loop {
        let info = registry.info("flaky").unwrap();
        if info.status == ConnectionStatus::Error {
            let error = info
                .last_error
                .as_deref()
                .expect("error status should carry a safe diagnostic");
            assert!(!error.is_empty());
            let debug = format!("{info:?}");
            for secret in ["flaky-secret-token", "flaky-secret-header"] {
                assert!(
                    !error.contains(secret),
                    "last_error leaked {secret}: {error}"
                );
                assert!(
                    !debug.contains(secret),
                    "ConnectionInfo leaked {secret}: {debug}"
                );
            }
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "flaky entry did not reach Error: {info:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.await.unwrap();
    assert!(registry.remove("flaky"));

    // Removing an entry while its supervisor waits between retries cancels the supervisor: no
    // further accept appears on the listener and shutdown joins cleanly.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let attempts = std::sync::Arc::new(AtomicUsize::new(0));
    let attempts_task = attempts.clone();
    let (close_tx, close_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        attempts_task.fetch_add(1, Ordering::SeqCst);
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        let _ = close_rx.await;
        drop(ws);
        while let Ok(Ok((_stream, _))) =
            tokio::time::timeout(Duration::from_millis(500), listener.accept()).await
        {
            attempts_task.fetch_add(1, Ordering::SeqCst);
        }
    });
    let mut registry2 = ConnectionRegistry::new();
    registry2
        .connect(
            "stoppable",
            "stoppable-profile",
            resolve_remote(&format!("ws://{addr}"), None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
    assert!(registry2.set_supervision(
        "stoppable",
        SupervisionPolicy {
            auto_reconnect: true,
            max_attempts: 3,
            base_delay_ms: 350,
            max_delay_ms: 350,
        }
    ));
    let _ = close_tx.send(());
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if registry2.info("stoppable").unwrap().status == ConnectionStatus::Closed {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "did not observe Closed"
        );
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    assert!(registry2.remove("stoppable"));
    server.await.unwrap();
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "removed entry must not reconnect after retry backoff"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn register_with_policy_can_disable_and_reenable_supervision_explicitly() {
    use hermes_protocol::{ConnectionStatus, GatewayClient, SupervisionPolicy};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let accepts_server = accepts.clone();
    let server = tokio::spawn(async move {
        // Initial socket: handshake, then drop to simulate a gateway crash.
        let (stream, _) = listener.accept().await.unwrap();
        accepts_server.fetch_add(1, Ordering::SeqCst);
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        drop(ws);

        // Second socket: only dialled once the caller hands supervision back to the registry.
        let (stream, _) = listener.accept().await.unwrap();
        accepts_server.fetch_add(1, Ordering::SeqCst);
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        while read_json(&mut ws).await.is_some() {}
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let mut registry = ConnectionRegistry::new();
    let info = registry
        .register_with_policy(
            "owned".to_owned(),
            "owned-profile".to_owned(),
            connection,
            SupervisionPolicy {
                auto_reconnect: false,
                max_attempts: 3,
                base_delay_ms: 15,
                max_delay_ms: 30,
            },
        )
        .unwrap();
    let policy = registry.supervision("owned").expect("policy readable");
    assert!(!policy.auto_reconnect);
    assert_eq!(policy.max_attempts, 3);
    assert!(registry.supervision("missing").is_none());

    // Once the socket closes, the disabled supervisor records Closed but never dials in the
    // background.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let now = registry.info("owned").unwrap();
        if now.status == ConnectionStatus::Closed {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "entry never reported Closed: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "registry must not dial while auto_reconnect is disabled"
    );

    // Re-enabling wakes the supervisor, which reconnects with a fresh instance.
    assert!(registry.set_auto_reconnect("owned", true));
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let now = registry.info("owned").unwrap();
        if now.status == ConnectionStatus::Ready && now.instance != info.instance {
            assert_eq!(now.profile, "owned-profile");
            assert!(now.last_error.is_none());
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "enabled supervisor did not reconnect: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(accepts.load(Ordering::SeqCst), 2);
    assert!(registry.remove("owned"));
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn supervisor_keeps_error_status_and_resumes_after_exhausting_attempts() {
    use hermes_protocol::{ConnectionStatus, Endpoint, SupervisionPolicy};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recover = Arc::new(AtomicBool::new(false));
    let attempts = Arc::new(AtomicUsize::new(0));
    let recover_server = recover.clone();
    let attempts_server = attempts.clone();
    let server = tokio::spawn(async move {
        // Initial socket succeeds, then drops.
        let (stream, _) = listener.accept().await.unwrap();
        attempts_server.fetch_add(1, Ordering::SeqCst);
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        drop(ws);

        // Failed attempts are accepted then dropped before the handshake completes (fast failure,
        // like a gateway still restarting). Once `recover` is set, the next attempt handshakes.
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            attempts_server.fetch_add(1, Ordering::SeqCst);
            if !recover_server.load(Ordering::SeqCst) {
                drop(stream);
                continue;
            }
            let mut ws = accept_async(stream).await.unwrap();
            handshake(&mut ws, json!({"server_requests": []})).await;
            while read_json(&mut ws).await.is_some() {}
            return;
        }
    });

    let mut registry = ConnectionRegistry::new();
    let info = registry
        .connect(
            "flaky",
            "flaky-profile",
            resolve_remote(&format!("ws://{addr}"), None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
    let mut headers = BTreeMap::new();
    headers.insert("X-Secret".to_owned(), "resume-secret-header".to_owned());
    assert!(registry.set_route(
        "flaky",
        Endpoint::Remote {
            url: format!("ws://{addr}"),
            token: Some("resume-secret-token".to_owned()),
            headers,
        },
        None,
    ));
    assert!(registry.set_supervision(
        "flaky",
        SupervisionPolicy {
            auto_reconnect: true,
            max_attempts: 1,
            base_delay_ms: 10,
            max_delay_ms: 25,
        }
    ));

    // Exhaust the single attempt: status becomes Error with a safe diagnostic.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let now = registry.info("flaky").unwrap();
        if now.status == ConnectionStatus::Error {
            let error = now
                .last_error
                .as_deref()
                .expect("Error state must keep a diagnostic");
            for secret in ["resume-secret-token", "resume-secret-header"] {
                assert!(!error.contains(secret), "last_error leaked {secret}");
            }
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "entry never reached Error: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    // The supervisor thread stays alive and keeps retrying after Error without a manual
    // reconnect call; the gateway now recovers and installs a new instance.
    let attempts_at_error = attempts.load(Ordering::SeqCst);
    recover.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let now = registry.info("flaky").unwrap();
        if now.status == ConnectionStatus::Ready && now.instance != info.instance {
            assert_eq!(now.profile, "flaky-profile");
            assert!(
                now.last_error.is_none(),
                "successful reconnect must clear last_error: {now:?}"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "supervisor did not resume after Error: {now:?}"
        );
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    assert!(
        attempts.load(Ordering::SeqCst) > attempts_at_error,
        "a new retry cycle should have dialled after Error"
    );
    assert!(registry.remove("flaky"));
    server.await.unwrap();
}

#[test]
fn retained_routes_expire_are_capped_and_clear_on_logout() {
    use std::time::Instant;

    fn endpoint(name: &str) -> Endpoint {
        Endpoint::Remote {
            url: format!("https://{name}.example.invalid"),
            token: None,
            headers: Default::default(),
        }
    }

    let mut registry = ConnectionRegistry::new();
    registry.set_retained_route_limits(Duration::from_secs(60), 2);
    registry.retain_endpoint("a", endpoint("a"));
    registry.retain_endpoint("b", endpoint("b"));
    assert_eq!(registry.retained_route_count(), 2);
    assert!(registry.endpoint_for("a").is_some());
    assert!(registry.endpoint_for("b").is_some());

    // Size cap evicts the oldest retained route first.
    registry.retain_endpoint("c", endpoint("c"));
    assert_eq!(registry.retained_route_count(), 2);
    assert!(registry.endpoint_for("a").is_none());
    assert!(registry.endpoint_for("b").is_some());
    assert!(registry.endpoint_for("c").is_some());

    // TTL expiry drops retained routes deterministically (no sleep needed).
    registry.set_retained_route_limits(Duration::from_secs(5), 5);
    let expired_at = Instant::now() + Duration::from_secs(6);
    registry.prune_retained_routes_at(expired_at);
    assert_eq!(registry.retained_route_count(), 0);
    assert!(registry.endpoint_for("b").is_none());
    assert!(registry.endpoint_for("c").is_none());

    // Logout clears retained routes for one profile or all profiles.
    registry.retain_endpoint("d", endpoint("d"));
    registry.retain_endpoint("e", endpoint("e"));
    registry.clear_retained_routes_for("d");
    assert!(registry.endpoint_for("d").is_none());
    assert!(registry.endpoint_for("e").is_some());
    registry.clear_retained_routes();
    assert_eq!(registry.retained_route_count(), 0);
    assert!(registry.endpoint_for("e").is_none());
}

/// The supervisor publishes each status it sets on the status stream: the drop, the failed
/// reconnect with its safe diagnostic, and the recovery with a new instance (HER-258).
#[tokio::test(flavor = "multi_thread")]
async fn supervisor_publishes_status_changes_on_the_status_stream() {
    use hermes_protocol::{ConnectionStatus, Endpoint, SupervisionPolicy};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recover = Arc::new(AtomicBool::new(false));
    let recover_server = recover.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        handshake(&mut ws, json!({"server_requests": []})).await;
        drop(ws);
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            if !recover_server.load(Ordering::SeqCst) {
                drop(stream);
                continue;
            }
            let mut ws = accept_async(stream).await.unwrap();
            handshake(&mut ws, json!({"server_requests": []})).await;
            while read_json(&mut ws).await.is_some() {}
            return;
        }
    });

    let mut registry = ConnectionRegistry::new();
    // Enable the stream before the connection exists so its first status is published too.
    let statuses = registry.route_status_changes().expect("status stream");
    assert!(
        registry.route_status_changes().is_none(),
        "the status stream is enabled once"
    );
    let info = registry
        .connect(
            "flaky",
            "flaky-profile",
            resolve_remote(&format!("ws://{addr}"), None).unwrap(),
            ClientIdentity::default(),
        )
        .unwrap();
    let mut headers = BTreeMap::new();
    headers.insert("X-Secret".to_owned(), "status-secret-header".to_owned());
    assert!(registry.set_route(
        "flaky",
        Endpoint::Remote {
            url: format!("ws://{addr}"),
            token: Some("status-secret-token".to_owned()),
            headers,
        },
        None,
    ));
    assert!(registry.set_supervision(
        "flaky",
        SupervisionPolicy {
            auto_reconnect: true,
            max_attempts: 1,
            base_delay_ms: 10,
            max_delay_ms: 25,
        }
    ));

    let mut seen = Vec::new();
    let drain = |seen: &mut Vec<hermes_protocol::ConnectionStatusChange>| {
        while let Ok(change) = statuses.try_recv() {
            seen.push(change);
        }
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        drain(&mut seen);
        if seen
            .iter()
            .any(|change| change.status == ConnectionStatus::Error)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no Error status was published: {seen:?}"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let first_closed = seen
        .iter()
        .position(|change| change.status == ConnectionStatus::Closed)
        .expect("the drop is published before the failed reconnect");
    let first_error = seen
        .iter()
        .position(|change| change.status == ConnectionStatus::Error)
        .unwrap();
    assert!(first_closed < first_error, "order: {seen:?}");
    let error = seen[first_error].clone();
    assert_eq!(error.key, "flaky");
    assert_eq!(error.profile, "flaky-profile");
    let diagnostic = error
        .last_error
        .as_deref()
        .expect("Error carries a diagnostic");
    for secret in ["status-secret-token", "status-secret-header"] {
        assert!(!diagnostic.contains(secret), "status leaked {secret}");
    }

    recover.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let ready = loop {
        drain(&mut seen);
        if let Some(found) = seen.iter().skip(first_error).find(|change| {
            change.status == ConnectionStatus::Ready && change.instance != info.instance
        }) {
            break found.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "recovery was not published: {seen:?}"
        );
        tokio::time::sleep(Duration::from_millis(3)).await;
    };
    assert!(ready.last_error.is_none(), "recovery clears the diagnostic");
    assert_eq!(
        registry.info("flaky").unwrap().status,
        ConnectionStatus::Ready
    );

    assert!(registry.remove("flaky"));
    server.await.unwrap();
}
