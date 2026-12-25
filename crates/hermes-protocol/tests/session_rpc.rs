//! Session RPCs (search/export/info/active list/activate/detach/transcript) against a mock gateway.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::requests::{
    session_activate_params, session_active_list_params, session_detach_params,
    session_export_params, session_info_params, session_search_params, session_transcript_params,
};
use hermes_protocol::{
    ClientIdentity, GatewayClient, ProtocolError, SessionActivateResult, SessionActiveListResult,
    SessionDetachResult, SessionExportResult, SessionInfoResult, SessionSearchResult,
    StoredTranscriptResult, resolve_remote,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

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

async fn reply(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    req: &Value,
    result: Value,
) {
    send_text(ws, json!({"jsonrpc":"2.0","id":req["id"],"result":result})).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_rpcs_parse_and_refusals_are_friendly() {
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

        let search = read_json(&mut ws).await;
        assert_eq!(search["method"], "session.search");
        assert_eq!(search["params"]["profile"], "karolina");
        assert_eq!(search["params"]["query"], "rollback");
        assert_eq!(search["params"]["limit"], 10);
        reply(&mut ws, &search, json!({"results": [{"id": "s1", "title": "Deploy", "snippet": "rollback", "source": "cli"}]})).await;

        let export = read_json(&mut ws).await;
        assert_eq!(export["method"], "session.export");
        assert_eq!(export["params"]["profile"], "karolina");
        assert_eq!(export["params"]["session_id"], "s1");
        assert_eq!(export["params"]["format"], "markdown");
        reply(
            &mut ws,
            &export,
            json!({"format":"markdown","filename":"s1.md","content":"# Deploy"}),
        )
        .await;

        let info = read_json(&mut ws).await;
        assert_eq!(info["method"], "session.info");
        assert_eq!(info["params"]["profile"], "karolina");
        assert_eq!(info["params"]["session_id"], "s1");
        reply(&mut ws, &info, json!({"session_id":"s1","provider":"anthropic","model":"claude","running":false,"revision":5,"execution_generation":2})).await;

        let active = read_json(&mut ws).await;
        assert_eq!(active["method"], "session.active_list");
        assert_eq!(active["params"]["profile"], "karolina");
        assert_eq!(active["params"]["current_session_id"], "rt-1");
        reply(
            &mut ws,
            &active,
            json!({"sessions":[{"id":"rt-1","current":true,"title":"Deploy","status":"idle"}]}),
        )
        .await;

        let activate = read_json(&mut ws).await;
        assert_eq!(activate["method"], "session.activate");
        assert_eq!(activate["params"]["profile"], "karolina");
        assert_eq!(activate["params"]["session_id"], "stored-1");
        reply(&mut ws, &activate, json!({
            "session_id":"rt-1","stored_session_id":"stored-1","messages":[{"role":"user","text":"Hi"}],
            "running":false,"execution_generation":2,"revision":5,"last_sequence":9,"replay_epoch":"e"
        })).await;

        let detach = read_json(&mut ws).await;
        assert_eq!(detach["method"], "session.detach");
        assert_eq!(detach["params"]["profile"], "karolina");
        assert_eq!(detach["params"]["session_id"], "rt-1");
        assert_eq!(detach["params"]["subscription_id"], "sub-1");
        assert_eq!(detach["params"]["end_reason"], "switching");
        reply(
            &mut ws,
            &detach,
            json!({"session_id":"rt-1","subscription_id":"sub-1","detached":true}),
        )
        .await;

        let transcript = read_json(&mut ws).await;
        assert_eq!(transcript["method"], "session.transcript");
        assert_eq!(transcript["params"]["profile"], "karolina");
        assert_eq!(transcript["params"]["session_id"], "stored-1");
        assert_eq!(transcript["params"]["cursor"], "c1");
        assert_eq!(transcript["params"]["limit"], 25);
        assert_eq!(transcript["params"]["order"], "latest");
        reply(
            &mut ws,
            &transcript,
            json!({
                "session_id":"stored-1","rows":[
                    {"role":"user","text":"Hello","row_id":1},
                    {"role":"assistant","text":"World","row_id":2,"row_kind":"message"}
                ],"next_cursor":"c2","reset":false,"available":true
            }),
        )
        .await;

        // Structured session refusals keep their reason in data.
        for (session_id, reason) in [
            ("missing", "not_found"),
            ("denied", "permission_denied"),
            ("other-profile", "profile_mismatch"),
        ] {
            let req = read_json(&mut ws).await;
            assert_eq!(req["method"], "session.info");
            assert_eq!(req["params"]["session_id"], session_id);
            send_text(
                &mut ws,
                json!({
                    "jsonrpc":"2.0","id":req["id"],
                    "error":{"code":-32000,"message":"refused","data":{"reason":reason}}
                }),
            )
            .await;
        }
        let _ = ws
            .close(Some(
                tokio_tungstenite::tungstenite::protocol::frame::CloseFrame {
                    code:
                        tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal,
                    reason: "done".into(),
                },
            ))
            .await;
    });

    let target = resolve_remote(&format!("ws://{addr}"), None).unwrap();
    let mut connection = GatewayClient::connect(target, ClientIdentity::default()).unwrap();
    let _notices = connection.take_notices().unwrap();
    connection.client.set_profile(Some("karolina"));

    let search: SessionSearchResult = serde_json::from_value(
        connection
            .client
            .request("session.search", session_search_params("rollback", 10))
            .expect("search"),
    )
    .unwrap();
    assert_eq!(search.results[0].id, "s1");
    assert_eq!(search.results[0].title, "Deploy");

    let export: SessionExportResult = serde_json::from_value(
        connection
            .client
            .request(
                "session.export",
                session_export_params("s1", Some("markdown")),
            )
            .expect("export"),
    )
    .unwrap();
    assert_eq!(export.filename, "s1.md");
    assert_eq!(export.content, "# Deploy");

    let info: SessionInfoResult = serde_json::from_value(
        connection
            .client
            .request("session.info", session_info_params("s1"))
            .expect("info"),
    )
    .unwrap();
    assert_eq!(info.id, "s1");
    assert_eq!(info.revision, Some(5));

    let active: SessionActiveListResult = serde_json::from_value(
        connection
            .client
            .request(
                "session.active_list",
                session_active_list_params(Some("rt-1")),
            )
            .expect("active_list"),
    )
    .unwrap();
    assert_eq!(active.sessions[0].id, "rt-1");
    assert!(active.sessions[0].current);

    let activate: SessionActivateResult = serde_json::from_value(
        connection
            .client
            .request(
                "session.activate",
                session_activate_params("stored-1", None),
            )
            .expect("activate"),
    )
    .unwrap();
    assert_eq!(activate.session_id, "rt-1");
    assert_eq!(activate.stored_session_id.as_deref(), Some("stored-1"));

    let detach: SessionDetachResult = serde_json::from_value(
        connection
            .client
            .request(
                "session.detach",
                session_detach_params("rt-1", "sub-1", Some("switching")),
            )
            .expect("detach"),
    )
    .unwrap();
    assert!(detach.detached);

    let transcript: StoredTranscriptResult = serde_json::from_value(
        connection
            .client
            .request(
                "session.transcript",
                session_transcript_params("stored-1", Some("c1"), Some(25), Some("latest")),
            )
            .expect("transcript"),
    )
    .unwrap();
    assert_eq!(transcript.rows.len(), 2);
    assert_eq!(transcript.rows[1].display_text(), "World");
    assert_eq!(transcript.next_cursor.as_deref(), Some("c2"));

    for (session_id, expected) in [
        ("missing", "no longer available"),
        ("denied", "denied access"),
        ("other-profile", "different profile"),
    ] {
        let error = connection
            .client
            .request("session.info", session_info_params(session_id))
            .expect_err("refusal");
        assert!(matches!(error, ProtocolError::Rpc { .. }));
        assert_eq!(
            error.friendly_refusal_message(),
            Some(match expected {
                "no longer available" => "That conversation is no longer available on the gateway.",
                "denied access" =>
                    "The gateway denied access to that conversation for this profile.",
                _ =>
                    "That conversation belongs to a different profile; switch profiles and try again.",
            })
        );
    }

    server.await.unwrap();
    connection.join();
}
