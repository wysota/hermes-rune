//! Session pin mirror over REST (`PATCH /api/sessions/{id}`) against a local mock gateway.
//! Covers the request shape for pin and unpin, an older gateway answering 404, and a network failure.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hermes_protocol::{
    Endpoint, ProtocolError, profile_rest_request, session_pin_patch_body, session_pin_patch_path,
};

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    body: String,
}

/// Answers one request with `status` and records what arrived.
fn spawn_one_shot(status: u16, body: &'static str) -> (String, Arc<Mutex<Vec<RecordedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gateway");
    let addr = listener.local_addr().expect("mock address");
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let sink = recorded.clone();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let request = read_request(&stream);
        sink.lock().expect("lock").push(request);
        let reason = if status == 404 { "Not Found" } else { "OK" };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body.as_bytes());
    });
    (format!("http://{addr}"), recorded)
}

fn read_request(stream: &TcpStream) -> RecordedRequest {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    reader.read_line(&mut request_line).expect("request line");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("header line");
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut body).expect("request body");
    }
    RecordedRequest {
        method,
        path,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn remote(url: &str) -> Endpoint {
    Endpoint::Remote {
        url: url.to_owned(),
        token: None,
        headers: BTreeMap::new(),
    }
}

fn push_pin(url: &str, id: &str, pinned: bool) -> Result<serde_json::Value, ProtocolError> {
    profile_rest_request(
        &remote(url),
        None,
        None,
        "PATCH",
        &session_pin_patch_path(id),
        Some(&session_pin_patch_body(pinned)),
    )
}

#[test]
fn pin_and_unpin_send_one_patch_with_only_the_flag() {
    let (url, requests) = spawn_one_shot(200, r#"{"ok":true}"#);
    let result = push_pin(&url, " s/1 ", true);
    assert!(result.is_ok(), "pin should succeed: {result:?}");
    let recorded = requests.lock().expect("lock")[0].clone();
    assert_eq!(recorded.method, "PATCH");
    assert_eq!(recorded.path, "/api/sessions/s%2F1");
    assert_eq!(recorded.body, r#"{"pinned":true}"#);

    let (url, requests) = spawn_one_shot(200, r#"{"ok":true}"#);
    assert!(push_pin(&url, "abc", false).is_ok());
    let recorded = requests.lock().expect("lock")[0].clone();
    assert_eq!(recorded.method, "PATCH");
    assert_eq!(recorded.path, "/api/sessions/abc");
    assert_eq!(recorded.body, r#"{"pinned":false}"#);
}

#[test]
fn older_gateway_without_the_route_is_a_refusal_not_a_transport_error() {
    let (url, _requests) = spawn_one_shot(404, r#"{"error":"not_found"}"#);
    let error = push_pin(&url, "abc", true).expect_err("404 must fail");
    assert!(
        matches!(error, ProtocolError::Rejected(_)),
        "404 from an older gateway should be a refusal: {error:?}"
    );
}

#[test]
fn network_failure_is_a_transport_error() {
    // Bind and drop the listener so the port refuses connections.
    let addr = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr");
    let error = push_pin(&format!("http://{addr}"), "abc", true).expect_err("no gateway");
    assert!(
        matches!(error, ProtocolError::Transport(_)),
        "a refused connection should be a transport error: {error:?}"
    );
}
