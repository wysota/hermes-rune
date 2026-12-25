//! Command catalog, completion and slash execution against an in-process mock gateway.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use hermes_protocol::requests::{
    command_dispatch_params, commands_catalog_params, complete_path_params, complete_slash_params,
    prompt_history_list_params, slash_exec_params,
};
use hermes_protocol::{
    ClientIdentity, CommandsCatalogResult, CompleteSlashResult, CompletionItemsResult,
    GatewayClient, PromptHistoryListResult, ProtocolError, SlashExecResult, resolve_remote,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_catalog_completions_slash_roundtrip_and_method_not_found() {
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
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":caps["id"],"result":{"server_requests":["approval"]}}),
        )
        .await;

        // commands.catalog (profile-scoped)
        let catalog = read_json(&mut ws).await;
        assert_eq!(catalog["method"], "commands.catalog");
        assert_eq!(catalog["params"]["profile"], "karolina");
        assert!(catalog["params"].get("session_id").is_none());
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":catalog["id"],"result":{
                "pairs":[["/help","Show help"]],
                "categories":[{"name":"Session","pairs":[["/new","New chat"],["/help","Show help"]]}],
                "canon":{"/reset":"/new"},
                "commands":{"/new":{"slash_exec":true,"argument_mode":"text"}}
            }}),
        )
        .await;

        // complete.slash
        let slash = read_json(&mut ws).await;
        assert_eq!(slash["method"], "complete.slash");
        assert_eq!(slash["params"]["profile"], "karolina");
        assert_eq!(slash["params"]["session_id"], "rt-1");
        assert_eq!(slash["params"]["text"], "/pers alic");
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":slash["id"],"result":{
                "items":[{"text":"alice","display":"Alice","meta":"personality","kind":"command"}],
                "replace_from":14
            }}),
        )
        .await;

        // complete.path
        let path = read_json(&mut ws).await;
        assert_eq!(path["method"], "complete.path");
        assert_eq!(path["params"]["profile"], "karolina");
        assert_eq!(path["params"]["session_id"], "rt-1");
        assert_eq!(path["params"]["word"], "@file:src");
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":path["id"],"result":{
                "items":[{"text":"@file:src/main.rs","display":"src/main.rs","meta":"Rust"}]
            }}),
        )
        .await;

        // slash.exec
        let exec = read_json(&mut ws).await;
        assert_eq!(exec["method"], "slash.exec");
        assert_eq!(exec["params"]["profile"], "karolina");
        assert_eq!(exec["params"]["session_id"], "rt-1");
        assert_eq!(exec["params"]["command"], "/status");
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":exec["id"],"result":{"type":"exec","output":"ready","status":"ok"}}),
        )
        .await;

        // prompt.history.list
        let history = read_json(&mut ws).await;
        assert_eq!(history["method"], "prompt.history.list");
        assert_eq!(history["params"]["profile"], "karolina");
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":history["id"],"result":{"entries":["first prompt"]}}),
        )
        .await;

        // command.dispatch is unsupported on an older gateway: -32601 marks method-not-found.
        let dispatch = read_json(&mut ws).await;
        assert_eq!(dispatch["method"], "command.dispatch");
        assert_eq!(dispatch["params"]["profile"], "karolina");
        send_text(
            &mut ws,
            json!({"jsonrpc":"2.0","id":dispatch["id"],"error":{"code":-32601,"message":"Method not found"}}),
        )
        .await;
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

    let catalog: CommandsCatalogResult = serde_json::from_value(
        connection
            .client
            .request("commands.catalog", commands_catalog_params(None))
            .expect("catalog"),
    )
    .unwrap();
    assert_eq!(catalog.canonical_name("/reset"), "/new");
    let entries = catalog.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].text, "/new");
    assert_eq!(entries[0].group.as_deref(), Some("Session"));

    let slash: CompleteSlashResult = serde_json::from_value(
        connection
            .client
            .request(
                "complete.slash",
                complete_slash_params("/pers alic", Some("rt-1")),
            )
            .expect("complete.slash"),
    )
    .unwrap();
    assert_eq!(slash.replace_from, Some(14));
    assert_eq!(slash.items[0].label(), "Alice");

    let paths: CompletionItemsResult = serde_json::from_value(
        connection
            .client
            .request(
                "complete.path",
                complete_path_params("@file:src", Some("rt-1"), None),
            )
            .expect("complete.path"),
    )
    .unwrap();
    assert_eq!(paths.items[0].text, "@file:src/main.rs");

    let exec: SlashExecResult = serde_json::from_value(
        connection
            .client
            .request("slash.exec", slash_exec_params("rt-1", "/status"))
            .expect("slash.exec"),
    )
    .unwrap();
    assert_eq!(exec.kind.as_deref(), Some("exec"));
    assert_eq!(exec.output.as_deref(), Some("ready"));

    let history: PromptHistoryListResult = serde_json::from_value(
        connection
            .client
            .request("prompt.history.list", prompt_history_list_params())
            .expect("history"),
    )
    .unwrap();
    assert_eq!(history.entries, ["first prompt"]);

    let error = connection
        .client
        .request(
            "command.dispatch",
            command_dispatch_params("status", None, Some("rt-1")),
        )
        .expect_err("older gateway refuses command.dispatch");
    assert!(matches!(error, ProtocolError::Rpc { code: -32601, .. }));
    assert!(error.is_method_not_found());

    server.await.unwrap();
    connection.join();
}
