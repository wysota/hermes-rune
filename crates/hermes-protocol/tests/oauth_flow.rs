//! Full RFC 8252 loopback OAuth flow against a local mock gateway.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use hermes_protocol::{
    CredentialKind, LoopbackError, OAuthTokens, ProtocolError, oauth_session_from_tokens,
    start_native_login,
};
use serde_json::Value;
use url::Url;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct MockResponse {
    status: u16,
    body: String,
    headers: Vec<(String, String)>,
}

impl MockResponse {
    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_owned(),
            headers: Vec::new(),
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

type Handler = dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static;

fn spawn_mock(
    expected_requests: usize,
    handler: impl Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
) -> (String, Arc<Mutex<Vec<RecordedRequest>>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gateway");
    let addr = listener.local_addr().expect("mock address");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let handler: Arc<Handler> = Arc::new(handler);
    let handle = std::thread::spawn(move || {
        for _ in 0..expected_requests {
            let (stream, _) = listener.accept().expect("accept request");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let request = read_request(&stream);
            recorded.lock().expect("lock").push(request.clone());
            let response = handler(&request);
            write_response(stream, response);
        }
    });
    (format!("http://{addr}"), requests, handle)
}

fn read_request(stream: &TcpStream) -> RecordedRequest {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    reader.read_line(&mut request_line).expect("request line");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut headers = HashMap::new();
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
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn write_response(mut stream: TcpStream, response: MockResponse) {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        401 => "Unauthorized",
        403 => "Forbidden",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).expect("response head");
    stream
        .write_all(response.body.as_bytes())
        .expect("response body");
}

fn base64url(bytes: &[u8]) -> String {
    hermes_protocol::encode_base64(bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn http_get(redirect_uri: &str, target: &str) -> String {
    let parsed = Url::parse(redirect_uri).expect("redirect URI");
    let host = parsed.host_str().expect("host");
    let port = parsed.port().expect("port");
    let mut stream = TcpStream::connect((host, port)).expect("connect loopback listener");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("read timeout");
    write!(
        stream,
        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .expect("write request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}

#[test]
fn native_oauth_loopback_exchanges_code_and_authenticates_bearer_requests() {
    let expected_challenge = Arc::new(Mutex::new(String::new()));
    let challenge_for_mock = expected_challenge.clone();
    let (base, requests, server) = spawn_mock(3, move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/hermes/auth/native/token") => {
                let body: Value = serde_json::from_str(&request.body).expect("token JSON body");
                assert_eq!(body["code"], "code-123");
                let verifier = body["code_verifier"].as_str().expect("verifier");
                assert!(!verifier.is_empty());
                let computed = base64url(
                    ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref(),
                );
                assert_eq!(
                    computed,
                    *challenge_for_mock.lock().expect("challenge"),
                    "PKCE verifier must match the challenge sent to authorize"
                );
                MockResponse::json(
                    200,
                    r#"{"access_token":"access-123","refresh_token":"refresh-456","expires_at":9999999999,"provider":"nous","user_id":"u-1"}"#,
                )
                .header("x-hermes-login-id", "login-42")
            }
            ("POST", "/hermes/api/auth/ws-ticket") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-123")
                );
                MockResponse::json(200, r#"{"ticket":"ticket-oauth","ttl_seconds":30}"#)
            }
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-123")
                );
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });

    let gateway = format!("{base}/hermes");
    let pending = start_native_login(&gateway, Some("nous")).expect("start native login");
    let authorize = Url::parse(&pending.authorize_url).expect("authorize URL");
    assert_eq!(authorize.path(), "/hermes/auth/native/authorize");
    let pairs: HashMap<String, String> = authorize.query_pairs().into_owned().collect();
    assert_eq!(
        pairs.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(pairs.get("provider").map(String::as_str), Some("nous"));
    assert_eq!(
        pairs.get("redirect_uri").map(String::as_str),
        Some(pending.redirect_uri.as_str())
    );
    assert_eq!(
        pairs.get("state").map(String::as_str),
        Some(pending.state.as_str())
    );
    *expected_challenge.lock().expect("challenge") = pairs["code_challenge"].clone();
    let state = pending.state.clone();
    let redirect_uri = pending.redirect_uri.clone();

    let cancel = Arc::new(AtomicBool::new(false));
    let waiter = std::thread::spawn(move || pending.wait_for_code(Duration::from_secs(5), &cancel));

    // A forged callback with a foreign state is rejected without ending the pending login.
    let forged = http_get(
        &redirect_uri,
        "/callback?code=attacker-code&state=not-our-state",
    );
    assert!(forged.contains("400"), "response was {forged}");
    assert!(forged.contains("no longer valid"));

    // The real callback resolves the flow and shows the close page.
    let success = http_get(
        &redirect_uri,
        &format!("/callback?code=code-123&state={state}"),
    );
    assert!(success.contains("200"), "response was {success}");
    assert!(success.contains("Signed in to Hermes"));

    let callback = waiter
        .join()
        .expect("waiter thread")
        .expect("callback accepted");
    assert_eq!(callback.code, "code-123");
    let tokens = callback.exchange().expect("token exchange");
    assert_eq!(tokens.access_token, "access-123");
    assert_eq!(tokens.refresh_token, "refresh-456");
    assert_eq!(tokens.provider, "nous");
    assert_eq!(tokens.login_id, "login-42");

    let session = oauth_session_from_tokens(&gateway, tokens).expect("oauth session");
    assert_eq!(session.credential_kind(), CredentialKind::OAuth);
    let debug = format!("{session:?}");
    assert!(!debug.contains("access-123"));
    assert!(!debug.contains("refresh-456"));
    assert!(debug.contains("OAuth"));

    let target = session.gateway_target().expect("ticket mint with bearer");
    assert!(
        target.url.ends_with("ticket=ticket-oauth"),
        "unexpected target {}",
        target.url
    );
    let page = session.list_sessions(40, 0).expect("bearer session list");
    assert_eq!(page.total, 0);

    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 3);
}

fn oauth_tokens(access: &str, refresh: &str, expires_at: f64) -> OAuthTokens {
    OAuthTokens {
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        expires_at,
        provider: "nous".to_owned(),
        user_id: "u-1".to_owned(),
        login_id: "login-1".to_owned(),
    }
}

#[test]
fn oauth_401_rotates_refresh_token_and_retries_with_the_new_bearer() {
    let (base, requests, server) = spawn_mock(3, |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                let auth = request
                    .headers
                    .get("authorization")
                    .cloned()
                    .unwrap_or_default();
                if auth == "Bearer access-old" {
                    MockResponse::json(401, r#"{"detail":"token expired"}"#)
                } else {
                    assert_eq!(auth, "Bearer access-new");
                    MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
                }
            }
            ("POST", "/hermes/auth/native/refresh") => {
                let body: Value = serde_json::from_str(&request.body).expect("refresh body");
                assert_eq!(body["refresh_token"], "refresh-old");
                MockResponse::json(
                    200,
                    r#"{"access_token":"access-new","refresh_token":"refresh-new","expires_at":9999999999,"provider":"nous","user_id":"u-1"}"#,
                )
                .header("x-hermes-login-id", "login-2")
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let gateway = format!("{base}/hermes");
    let session = oauth_session_from_tokens(
        &gateway,
        oauth_tokens("access-old", "refresh-old", 9999999999.0),
    )
    .expect("oauth session");
    let page = session
        .list_sessions(40, 0)
        .expect("retry after refresh succeeds");
    assert_eq!(page.total, 0);
    assert_eq!(session.credential_kind(), CredentialKind::OAuth);
    let debug = format!("{session:?}");
    assert!(!debug.contains("access-old"));
    assert!(!debug.contains("access-new"));
    assert!(!debug.contains("refresh-old"));
    assert!(!debug.contains("refresh-new"));
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 3);
}

#[test]
fn oauth_refresh_refusal_surfaces_auth_error_without_retrying_the_request() {
    let (base, requests, server) = spawn_mock(2, |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-old")
                );
                MockResponse::json(401, r#"{"detail":"expired"}"#)
            }
            ("POST", "/hermes/auth/native/refresh") => {
                MockResponse::json(401, r#"{"detail":"invalid refresh token"}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let gateway = format!("{base}/hermes");
    let session = oauth_session_from_tokens(
        &gateway,
        oauth_tokens("access-old", "refresh-bad", 9999999999.0),
    )
    .expect("oauth session");
    let error = session
        .list_sessions(40, 0)
        .expect_err("expired refresh surfaces an auth error");
    assert!(matches!(error, ProtocolError::Auth(_)), "got {error:?}");
    assert!(
        error.to_string().contains("refused OAuth token refresh"),
        "unexpected error: {error}"
    );
    assert_eq!(requests.lock().expect("lock").len(), 2);
    assert_eq!(session.credential_kind(), CredentialKind::OAuth);
    server.join().expect("mock server");
}

#[test]
fn oauth_near_expiry_refreshes_before_the_first_request() {
    let (base, requests, server) = spawn_mock(2, |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/hermes/auth/native/refresh") => {
                let body: Value = serde_json::from_str(&request.body).expect("refresh body");
                assert_eq!(body["refresh_token"], "refresh-old");
                MockResponse::json(
                    200,
                    r#"{"access_token":"access-new","refresh_token":"refresh-new","expires_at":9999999999,"provider":"nous","user_id":"u-1"}"#,
                )
            }
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-new")
                );
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let gateway = format!("{base}/hermes");
    let session =
        oauth_session_from_tokens(&gateway, oauth_tokens("access-old", "refresh-old", 1.0))
            .expect("oauth session");
    session.list_sessions(40, 0).expect("proactive refresh");
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 2);
}

#[test]
fn remote_session_headers_reach_ticket_and_rest_and_stay_redacted() {
    let (base, requests, server) = spawn_mock(2, |request| {
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id")
        );
        assert_eq!(
            request
                .headers
                .get("cf-access-client-secret")
                .map(String::as_str),
            Some("cf-secret")
        );
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("Bearer access-123")
        );
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/hermes/api/auth/ws-ticket") => {
                MockResponse::json(200, r#"{"ticket":"ticket-hdr","ttl_seconds":30}"#)
            }
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let gateway = format!("{base}/hermes");
    let session = oauth_session_from_tokens(
        &gateway,
        oauth_tokens("access-123", "refresh-456", 9999999999.0),
    )
    .expect("oauth session")
    .with_headers([
        ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
        ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
    ])
    .expect("custom headers accepted");
    let debug = format!("{session:?}");
    assert!(debug.contains("<2 headers>"));
    assert!(!debug.contains("cf-secret"));
    let target = session.gateway_target().expect("ticket with headers");
    assert_eq!(
        target
            .headers
            .get("CF-Access-Client-Secret")
            .map(String::as_str),
        Some("cf-secret")
    );
    assert!(!format!("{target:?}").contains("cf-secret"));
    session.list_sessions(40, 0).expect("REST with headers");
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 2);

    let conflict = oauth_session_from_tokens(
        &gateway,
        oauth_tokens("access-123", "refresh-456", 9999999999.0),
    )
    .unwrap()
    .with_headers([("Authorization".to_owned(), "Bearer bad".to_owned())])
    .expect_err("oauth bearer cannot be overridden by a custom header");
    assert!(conflict.to_string().contains("Authorization"));
}

#[test]
fn loopback_rejects_error_callback_and_honours_cancel_and_timeout() {
    let pending = start_native_login("http://127.0.0.1:9119", None).expect("pending login");
    let redirect_uri = pending.redirect_uri.clone();
    let state = pending.state.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let waiter = std::thread::spawn(move || pending.wait_for_code(Duration::from_secs(5), &cancel));
    let denied = http_get(
        &redirect_uri,
        &format!("/callback?state={state}&error=access_denied&error_description=user%20said%20no"),
    );
    assert!(
        denied.contains("Sign-in cancelled"),
        "response was {denied}"
    );
    let error = waiter
        .join()
        .expect("waiter thread")
        .expect_err("cancelled flow returns an error");
    assert!(matches!(error, LoopbackError::Cancelled(_)));

    let pending = start_native_login("http://127.0.0.1:9119", None).expect("pending login");
    let cancel = Arc::new(AtomicBool::new(true));
    let error = pending
        .wait_for_code(Duration::from_secs(5), &cancel)
        .expect_err("pre-cancelled flow stops");
    assert!(matches!(error, LoopbackError::Cancelled(_)));

    let pending = start_native_login("http://127.0.0.1:9119", None).expect("pending login");
    let cancel = Arc::new(AtomicBool::new(false));
    let error = pending
        .wait_for_code(Duration::from_millis(0), &cancel)
        .expect_err("zero timeout stops");
    assert_eq!(error, LoopbackError::TimedOut);
    assert!(!cancel.load(Ordering::Relaxed));
}

#[test]
fn native_oauth_exchange_refresh_and_ticket_send_connection_headers() {
    let (base, requests, server) = spawn_mock(4, |request| {
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id"),
            "missing connection header on {} {}",
            request.method,
            request.path
        );
        assert_eq!(
            request
                .headers
                .get("cf-access-client-secret")
                .map(String::as_str),
            Some("cf-secret"),
            "missing connection secret on {} {}",
            request.method,
            request.path
        );
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/hermes/auth/native/token") => {
                let body: Value = serde_json::from_str(&request.body).expect("token body");
                assert_eq!(body["code"], "code-protected");
                MockResponse::json(
                    200,
                    r#"{"access_token":"access-old","refresh_token":"refresh-old","expires_at":1.0,"provider":"nous","user_id":"u-1"}"#,
                )
            }
            ("POST", "/hermes/auth/native/refresh") => {
                let body: Value = serde_json::from_str(&request.body).expect("refresh body");
                assert_eq!(body["refresh_token"], "refresh-old");
                MockResponse::json(
                    200,
                    r#"{"access_token":"access-new","refresh_token":"refresh-new","expires_at":9999999999,"provider":"nous","user_id":"u-1"}"#,
                )
            }
            ("POST", "/hermes/api/auth/ws-ticket") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-new")
                );
                MockResponse::json(200, r#"{"ticket":"ticket-protected","ttl_seconds":30}"#)
            }
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-new")
                );
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });

    let gateway = format!("{base}/hermes");
    let headers = vec![
        ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
        ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
    ];
    let tokens = hermes_protocol::exchange_native_code(
        &gateway,
        "code-protected",
        "verifier-protected",
        headers.clone(),
    )
    .expect("token exchange sends headers");
    let session = hermes_protocol::oauth_session_from_tokens_with_headers(
        &gateway,
        OAuthTokens {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_at: tokens.expires_at,
            provider: tokens.provider,
            user_id: tokens.user_id,
            login_id: tokens.login_id,
        },
        headers,
    )
    .expect("header-protected oauth session");
    let target = session
        .gateway_target()
        .expect("refresh and ticket mint send headers");
    assert!(target.url.ends_with("ticket=ticket-protected"));
    assert_eq!(
        target
            .headers
            .get("CF-Access-Client-Id")
            .map(String::as_str),
        Some("cf-id")
    );
    session
        .list_sessions(40, 0)
        .expect("session list sends headers");
    assert_eq!(requests.lock().expect("lock").len(), 4);
    server.join().expect("mock server");
}

#[test]
fn concurrent_near_expiry_requests_serialize_oauth_refresh_once() {
    use std::collections::HashSet;
    use std::sync::Barrier;

    let seen_refresh_tokens = Arc::new(Mutex::new(HashSet::new()));
    let seen_for_mock = seen_refresh_tokens.clone();
    let (base, requests, server) = spawn_mock(9, move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/hermes/auth/native/refresh") => {
                let body: Value = serde_json::from_str(&request.body).expect("refresh body");
                let token = body["refresh_token"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if !seen_for_mock.lock().expect("lock").insert(token.clone()) {
                    return MockResponse::json(401, r#"{"detail":"refresh token already used"}"#);
                }
                assert_eq!(token, "refresh-old");
                MockResponse::json(
                    200,
                    r#"{"access_token":"access-new","refresh_token":"refresh-new","expires_at":9999999999,"provider":"nous","user_id":"u-1"}"#,
                )
            }
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                assert_eq!(
                    request.headers.get("authorization").map(String::as_str),
                    Some("Bearer access-new")
                );
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let gateway = format!("{base}/hermes");
    let session = Arc::new(
        oauth_session_from_tokens(&gateway, oauth_tokens("access-old", "refresh-old", 1.0))
            .expect("oauth session"),
    );
    let barrier = Arc::new(Barrier::new(8));
    let mut workers = Vec::new();
    for _ in 0..8 {
        let session = session.clone();
        let barrier = barrier.clone();
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            session
                .list_sessions(40, 0)
                .map(|page| page.total)
                .map_err(|error| error.to_string())
        }));
    }
    for worker in workers {
        let total = worker
            .join()
            .expect("worker thread")
            .expect("every worker succeeds after one shared refresh");
        assert_eq!(total, 0);
    }
    server.join().expect("mock server");
    let requests = requests.lock().expect("lock");
    let refresh_posts = requests
        .iter()
        .filter(|request| request.path == "/hermes/auth/native/refresh")
        .count();
    assert_eq!(refresh_posts, 1, "exactly one refresh POST expected");
    assert_eq!(requests.len(), 9);
    assert_eq!(
        seen_refresh_tokens.lock().expect("lock").len(),
        1,
        "the refresh token must be spent once"
    );
}

#[test]
fn native_oauth_loopback_ignores_silent_connection_before_callback() {
    let pending = start_native_login("http://127.0.0.1:9119", Some("nous")).expect("pending login");
    let redirect_uri = pending.redirect_uri.clone();
    let state = pending.state.clone();
    let authorize = Url::parse(&pending.authorize_url).expect("authorize URL");
    let challenge = authorize
        .query_pairs()
        .find(|(key, _)| key == "code_challenge")
        .map(|(_, value)| value.into_owned())
        .expect("challenge");
    let verifier = pending.verifier.clone();
    let computed = {
        let bytes = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
        base64url(bytes.as_ref())
    };
    assert_eq!(computed, challenge);

    // A silent browser preconnect sits on the listener first; it must not abort the flow.
    let parsed = Url::parse(&redirect_uri).expect("redirect URI");
    let host = parsed.host_str().expect("host");
    let port = parsed.port().expect("port");
    let _silent = TcpStream::connect((host, port)).expect("silent connect");

    let cancel = Arc::new(AtomicBool::new(false));
    let waiter = std::thread::spawn(move || pending.wait_for_code(Duration::from_secs(5), &cancel));
    let success = http_get(
        &redirect_uri,
        &format!("/callback?code=code-after-silent&state={state}"),
    );
    assert!(success.contains("200"), "response was {success}");
    assert!(success.contains("Signed in to Hermes"));
    let callback = waiter
        .join()
        .expect("waiter thread")
        .expect("callback accepted after silent connection");
    assert_eq!(callback.code, "code-after-silent");
}

#[test]
fn oauth_helper_debug_output_redacts_verifier_code_and_state() {
    let pair = hermes_protocol::generate_pkce_pair().expect("pkce pair");
    let debug = format!("{pair:?}");
    assert!(debug.contains("PkcePair"));
    assert!(!debug.contains(&pair.verifier), "verifier leaked: {debug}");

    let pending = hermes_protocol::start_native_login("http://127.0.0.1:9119/hermes", Some("nous"))
        .expect("pending login");
    let debug = format!("{pending:?}");
    assert!(debug.contains("PendingNativeLogin"));
    assert!(
        !debug.contains(&pending.verifier),
        "verifier leaked: {debug}"
    );
    assert!(!debug.contains(&pending.state), "state leaked: {debug}");

    let callback = hermes_protocol::NativeLoginCallback {
        code: "secret-code-value".to_owned(),
        verifier: "secret-verifier-value".to_owned(),
        base_url: "http://127.0.0.1:9119/hermes".to_owned(),
    };
    let debug = format!("{callback:?}");
    assert!(debug.contains("NativeLoginCallback"));
    assert!(!debug.contains("secret-code-value"), "code leaked: {debug}");
    assert!(
        !debug.contains("secret-verifier-value"),
        "verifier leaked: {debug}"
    );
}

#[test]
fn authorize_preflight_with_headers_resolves_external_provider_without_leaking_headers() {
    let (base, requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "GET");
        assert!(
            request
                .path
                .starts_with("/hermes/auth/native/authorize?code_challenge=challenge-1"),
            "unexpected path {}",
            request.path
        );
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id")
        );
        assert_eq!(
            request
                .headers
                .get("cf-access-client-secret")
                .map(String::as_str),
            Some("cf-secret")
        );
        MockResponse::json(302, "").header(
            "Location",
            "https://idp.example/oauth/authorize?client_id=hermes&state=abc",
        )
    });
    let gateway = format!("{base}/hermes");
    let authorize = format!(
        "{gateway}/auth/native/authorize?code_challenge=challenge-1&redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fcallback&state=abc"
    );
    let launch = hermes_protocol::resolve_native_authorize_url(
        &gateway,
        &authorize,
        [
            ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
            ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
        ],
    )
    .expect("preflight resolves external redirect");
    assert_eq!(
        launch.url,
        "https://idp.example/oauth/authorize?client_id=hermes&state=abc"
    );
    assert!(launch.resolved_redirect);
    assert_eq!(launch.browser_limitation, None);
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 1);
}

#[test]
fn authorize_preflight_follows_same_origin_redirects_and_keeps_headers_on_gateway_only() {
    let (base, requests, server) = spawn_mock(2, |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id")
        );
        match request.path.as_str() {
            "/hermes/auth/native/authorize?state=s1" => MockResponse::json(302, "")
                .header("Location", "/hermes/auth/native/authorize/step?state=s1"),
            "/hermes/auth/native/authorize/step?state=s1" => {
                MockResponse::json(302, "").header("Location", "https://idp.example/login?state=s1")
            }
            other => panic!("unexpected path {other}"),
        }
    });
    let gateway = format!("{base}/hermes");
    let authorize = format!("{gateway}/auth/native/authorize?state=s1");
    let launch = hermes_protocol::resolve_native_authorize_url(
        &gateway,
        &authorize,
        [
            ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
            ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
        ],
    )
    .expect("same-origin redirect chain resolved");
    assert_eq!(launch.url, "https://idp.example/login?state=s1");
    assert!(launch.resolved_redirect);
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 2);
}

#[test]
fn authorize_preflight_reports_browser_limitation_or_refusal_clearly() {
    let (base, _requests, server) = spawn_mock(2, |request| {
        if request
            .headers
            .get("cf-access-client-id")
            .map(String::as_str)
            == Some("cf-id")
        {
            MockResponse::json(200, "<html>consent</html>")
        } else {
            MockResponse::json(403, "<html>header required</html>")
        }
    });
    let gateway = format!("{base}/hermes");
    let authorize = format!("{gateway}/auth/native/authorize?state=s2");
    let launch = hermes_protocol::resolve_native_authorize_url(
        &gateway,
        &authorize,
        [("CF-Access-Client-Id".to_owned(), "cf-id".to_owned())],
    )
    .expect("gateway-hosted page returns fallback");
    assert_eq!(launch.url, authorize);
    assert!(!launch.resolved_redirect);
    let limitation = launch
        .browser_limitation
        .expect("browser limitation is reported");
    assert!(limitation.contains("browsers cannot attach custom connection headers"));
    assert!(limitation.contains("Hermes Desktop"));
    server.join().expect("mock server");

    // A gateway-hosted page that is public works in a normal browser without headers.
    let (base, _requests, server) = spawn_mock(2, |_request| {
        MockResponse::json(200, "<html>consent</html>")
    });
    let gateway = format!("{base}/hermes");
    let authorize = format!("{gateway}/auth/native/authorize?state=public");
    let launch = hermes_protocol::resolve_native_authorize_url(
        &gateway,
        &authorize,
        [("CF-Access-Client-Id".to_owned(), "cf-id".to_owned())],
    )
    .expect("public gateway page launch");
    assert_eq!(launch.url, authorize);
    assert!(!launch.resolved_redirect);
    assert!(launch.browser_limitation.is_none());
    server.join().expect("mock server");

    for status in [401, 403] {
        let (base, _requests, server) = spawn_mock(1, move |_request| {
            MockResponse::json(status, r#"{"detail":"header required"}"#)
        });
        let gateway = format!("{base}/hermes");
        let authorize = format!("{gateway}/auth/native/authorize?state=s3");
        let error = hermes_protocol::resolve_native_authorize_url(
            &gateway,
            &authorize,
            [("CF-Access-Client-Id".to_owned(), "cf-id".to_owned())],
        )
        .expect_err("header-refused authorize endpoint must not open a broken browser page");
        let message = error.to_string();
        assert!(
            message.contains("browsers cannot send them") && message.contains("Hermes Desktop"),
            "unexpected error: {message}"
        );
        server.join().expect("mock server");
    }
}

#[test]
fn authorize_preflight_without_headers_keeps_url_and_does_not_dial() {
    let authorize = "http://127.0.0.1:1/hermes/auth/native/authorize?state=offline";
    let launch = hermes_protocol::resolve_native_authorize_url(
        "http://127.0.0.1:1/hermes",
        authorize,
        std::iter::empty::<(String, String)>(),
    )
    .expect("no headers means no network preflight");
    assert_eq!(launch.url, authorize);
    assert!(!launch.resolved_redirect);
    assert_eq!(launch.browser_limitation, None);

    let error = hermes_protocol::resolve_native_authorize_url(
        "https://gateway.example/hermes",
        "https://other.example/auth/native/authorize",
        [("CF-Access-Client-Id".to_owned(), "cf-id".to_owned())],
    )
    .expect_err("headers must never be sent to another origin");
    assert!(error.to_string().contains("gateway origin"));
}

#[test]
fn device_flow_requests_code_polls_backoff_and_keeps_tokens_in_memory() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let polls = Arc::new(AtomicUsize::new(0));
    let polls_for_mock = polls.clone();
    let (base, requests, server) = spawn_mock(4, move |request| {
        assert_eq!(request.method, "POST");
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id"),
            "device flow must send connection headers on {}",
            request.path
        );
        match request.path.as_str() {
            "/api/oauth/device/code" => {
                assert!(request.body.contains("client_id=nous-desktop"));
                assert!(request.body.contains("scope=openid"));
                MockResponse::json(
                    200,
                    r#"{"device_code":"device-secret","user_code":"ABCD-EFGH","verification_uri":"https://portal.example/device","verification_uri_complete":"https://portal.example/device?user_code=ABCD-EFGH","expires_in":600,"interval":2}"#,
                )
            }
            "/api/oauth/token" => {
                assert!(
                    request.body.contains(
                        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"
                    )
                );
                assert!(request.body.contains("client_id=nous-desktop"));
                assert!(request.body.contains("device_code=device-secret"));
                match polls_for_mock.fetch_add(1, Ordering::SeqCst) {
                    0 => MockResponse::json(400, r#"{"error":"authorization_pending"}"#),
                    1 => MockResponse::json(
                        400,
                        r#"{"error":"slow_down","error_description":"slow down","interval":7}"#,
                    ),
                    _ => MockResponse::json(
                        200,
                        r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":3600,"provider":"nous","user_id":"u1"}"#,
                    ),
                }
            }
            other => panic!("unexpected path {other}"),
        }
    });
    let headers = [
        ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
        ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
    ];
    let device = hermes_protocol::request_device_code(
        &base,
        "nous-desktop",
        Some("openid"),
        headers.clone(),
    )
    .expect("device code");
    assert_eq!(device.user_code, "ABCD-EFGH");
    assert_eq!(device.verification_uri, "https://portal.example/device");
    assert_eq!(
        device.verification_uri_complete.as_deref(),
        Some("https://portal.example/device?user_code=ABCD-EFGH")
    );
    assert_eq!(device.expires_in, 600);
    assert_eq!(device.interval, 2);
    let debug = format!("{device:?}");
    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains("device-secret"));

    assert!(matches!(
        hermes_protocol::poll_device_token(
            &base,
            "nous-desktop",
            &device.device_code,
            headers.clone()
        )
        .expect("pending poll"),
        hermes_protocol::DevicePoll::Pending
    ));
    match hermes_protocol::poll_device_token(
        &base,
        "nous-desktop",
        &device.device_code,
        headers.clone(),
    )
    .expect("slow_down poll")
    {
        hermes_protocol::DevicePoll::SlowDown(delay) => {
            assert_eq!(delay, Duration::from_secs(7))
        }
        other => panic!("expected slow_down, got {other:?}"),
    }
    let tokens = match hermes_protocol::poll_device_token(
        &base,
        "nous-desktop",
        &device.device_code,
        headers.clone(),
    )
    .expect("authorized poll")
    {
        hermes_protocol::DevicePoll::Authorized(tokens) => tokens,
        other => panic!("expected authorized, got {other:?}"),
    };
    assert_eq!(tokens.access_token, "access-1");
    assert_eq!(tokens.refresh_token, "refresh-1");
    assert!(tokens.expires_at > 1_700_000_000.0);
    assert!(!format!("{tokens:?}").contains("access-1"));
    let session = hermes_protocol::oauth_session_from_tokens_with_headers(&base, tokens, headers)
        .expect("in-memory oauth session");
    assert_eq!(session.credential_kind(), CredentialKind::OAuth);
    let debug = format!("{session:?}");
    assert!(!debug.contains("access-1"));
    assert!(!debug.contains("refresh-1"));
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 4);
}

#[test]
fn device_flow_maps_terminal_poll_errors_to_clear_auth_failures() {
    for (error, message) in [
        ("access_denied", "denied"),
        ("expired_token", "expired"),
        ("invalid_grant", "invalid_grant"),
    ] {
        let (base, _requests, server) = spawn_mock(1, move |_request| {
            MockResponse::json(
                400,
                &format!(r#"{{"error":"{error}","error_description":"nope"}}"#),
            )
        });
        let failure = hermes_protocol::poll_device_token(
            &base,
            "client",
            "device",
            std::iter::empty::<(String, String)>(),
        )
        .expect_err("terminal OAuth error must not be reported as pending");
        assert!(
            failure.to_string().contains(message),
            "unexpected error for {error}: {failure}"
        );
        server.join().expect("mock server");
    }
}

#[test]
fn device_flow_wait_cancels_promptly_during_a_long_poll_interval() {
    let (base, requests, server) = spawn_mock(1, |_request| {
        MockResponse::json(400, r#"{"error":"authorization_pending"}"#)
    });
    let device = hermes_protocol::DeviceCodeResponse {
        device_code: "device-wait-cancel".to_owned(),
        user_code: "CODE".to_owned(),
        verification_uri: "https://portal.example/device".to_owned(),
        verification_uri_complete: None,
        expires_in: 600,
        interval: 60,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_setter = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        cancel_setter.store(true, Ordering::SeqCst);
    });
    let started = std::time::Instant::now();
    let error = hermes_protocol::wait_for_device_token(
        &base,
        "client",
        &device,
        std::iter::empty::<(String, String)>(),
        Some(&cancel),
    )
    .expect_err("cancelled wait must fail");
    assert!(
        error.to_string().contains("cancelled"),
        "unexpected error: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation should not wait for the 60s interval: {:?}",
        started.elapsed()
    );
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 1);
}

#[test]
fn authorize_preflight_cancellation_returns_promptly_while_gateway_is_slow() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    let (base, _requests, server) = spawn_mock(1, |_request| {
        std::thread::sleep(Duration::from_millis(600));
        MockResponse::json(302, "")
            .header("Location", "https://idp.example/oauth/authorize?state=s1")
    });
    let gateway = format!("{base}/hermes");
    let authorize = format!("{gateway}/auth/native/authorize?state=s1");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_thread = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        cancel_thread.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let error = hermes_protocol::resolve_native_authorize_url_with_cancel(
        &gateway,
        &authorize,
        [("CF-Access-Client-Id".to_owned(), "cf-id".to_owned())],
        Some(cancel),
    )
    .expect_err("cancelled preflight must stop");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(300),
        "cancel should return promptly, took {elapsed:?}"
    );
    assert!(
        error.to_string().contains("cancelled"),
        "unexpected error: {error}"
    );
    canceller.join().expect("canceller");
    server.join().expect("mock server");
}

#[test]
fn cloud_region_config_discovery_and_validation_are_safe_and_redacted() {
    use hermes_protocol::{
        CloudRegionDirectory, CloudRegionKind, fetch_cloud_regions_from_portal,
        parse_cloud_regions_config, validate_cloud_region_url,
    };

    let config = r#"{
        "regions": [
            {
                "id": "eu",
                "label": "EU Gateway",
                "base_url": "https://eu.example/hermes/",
                "client_id": "eu-client",
                "kind": "gateway"
            },
            {
                "id": "staging_portal",
                "label": "Staging Portal",
                "base_url": "https://portal.staging.example/",
                "kind": "portal",
                "client_id": "portal-client",
                "supports_socket_ticket": false
            }
        ]
    }"#;
    let directory = CloudRegionDirectory::from_sources(
        "https://gateway.example/hermes/",
        Some(config),
        Some("https://portal.override.example/"),
    )
    .expect("directory from sources");
    assert_eq!(
        directory
            .regions()
            .iter()
            .map(|region| region.id.as_str())
            .collect::<Vec<_>>(),
        ["gateway", "nous_portal", "eu", "staging_portal"]
    );
    let gateway = directory.resolve("gateway").expect("gateway");
    assert_eq!(gateway.base_url, "https://gateway.example/hermes");
    assert_eq!(gateway.kind, CloudRegionKind::Gateway);
    assert!(gateway.supports_socket_ticket);
    let portal = directory.resolve("portal").expect("portal alias");
    assert_eq!(portal.id, "nous_portal");
    assert_eq!(portal.base_url, "https://portal.override.example");
    assert_eq!(portal.kind, CloudRegionKind::Portal);
    assert!(!portal.supports_socket_ticket);
    assert_eq!(
        portal.client_id_for_provider("ignored-provider"),
        hermes_protocol::DEFAULT_DEVICE_CLIENT_ID
    );
    let eu = directory.resolve("eu").expect("eu");
    assert_eq!(eu.label, "EU Gateway");
    assert_eq!(eu.client_id_for_provider("other"), "eu-client");
    let staging = directory.resolve("staging_portal").expect("staging");
    assert_eq!(staging.kind, CloudRegionKind::Portal);
    assert_eq!(staging.client_id_for_provider("other"), "portal-client");
    assert!(directory.resolve("missing").is_err());

    // Loopback HTTP is allowed for local dev/tests; remote plain HTTP is rejected.
    assert_eq!(
        validate_cloud_region_url("http://127.0.0.1:8080/hermes/").expect("loopback http"),
        "http://127.0.0.1:8080/hermes"
    );
    assert_eq!(
        validate_cloud_region_url("https://eu.example/hermes/").expect("https"),
        "https://eu.example/hermes"
    );
    for rejected in [
        "",
        "ftp://eu.example",
        "http://eu.example",
        "https://user:url-secret@eu.example",
        "https://eu.example/?token=url-secret",
        "https://eu.example/#url-secret",
        "https://eu.example/bad path",
    ] {
        let error = validate_cloud_region_url(rejected).expect_err("must reject endpoint");
        let rendered = format!("{error} {error:?}");
        assert!(
            !rendered.contains("url-secret"),
            "leaked secret: {rendered}"
        );
        assert!(
            !rendered.contains("eu.example"),
            "validation error echoed the rejected URL: {rendered}"
        );
    }
    for (bad, expected) in [
        ("not json", "not valid JSON"),
        (
            r#"[{"id":"x","base_url":"https://x.example"},{"id":"x","base_url":"https://y.example"}]"#,
            "duplicate",
        ),
        (r#"[{"id":"x"}]"#, "missing base_url"),
        (r#"{"regions":"nope"}"#, "regions"),
    ] {
        let error = parse_cloud_regions_config(bad).expect_err("invalid config");
        assert!(
            error.to_string().contains(expected),
            "expected `{expected}` in {error}"
        );
    }
    let debug = format!("{:?}", directory);
    assert!(!debug.contains("url-secret"));

    // Portal discovery sends connection headers, validates the advertised endpoints and omits
    // secrets from its errors.
    let (base, requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/api/oauth/regions");
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id")
        );
        assert_eq!(
            request
                .headers
                .get("cf-access-client-secret")
                .map(String::as_str),
            Some("cf-discovery-secret")
        );
        MockResponse::json(
            200,
            r#"{"regions":[{"id":"us","label":"US Portal","base_url":"http://127.0.0.1:9","kind":"portal"}]}"#,
        )
    });
    let discovered = fetch_cloud_regions_from_portal(
        &base,
        [
            ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
            (
                "CF-Access-Client-Secret".to_owned(),
                "cf-discovery-secret".to_owned(),
            ),
        ],
    )
    .expect("discover regions");
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].id, "us");
    assert_eq!(discovered[0].kind, CloudRegionKind::Portal);
    server.join().expect("mock portal");
    assert_eq!(requests.lock().expect("lock").len(), 1);
    let directory = directory
        .with_portal_discovery(&serde_json::json!({ "regions": [
            { "id": "us", "label": "US Portal", "base_url": "http://127.0.0.1:9", "kind": "portal" }
        ]}))
        .expect("merge discovered regions");
    assert!(directory.resolve("us").is_ok());

    let (base, _requests, server) = spawn_mock(1, |_request| {
        MockResponse::json(404, r#"{"detail":"no discovery here"}"#)
    });
    let error = fetch_cloud_regions_from_portal(
        &base,
        [("X-Secret".to_owned(), "cf-discovery-secret".to_owned())],
    )
    .expect_err("404 discovery must fail clearly");
    let rendered = format!("{error} {error:?}");
    assert!(rendered.contains("HTTP 404"), "{rendered}");
    assert!(!rendered.contains("cf-discovery-secret"), "{rendered}");
    server.join().expect("mock portal");

    // Plain-text error bodies still carry the status/detail without leaking headers.
    let (base, _requests, server) =
        spawn_mock(1, |_request| MockResponse::json(404, "not-found-plain"));
    let error = fetch_cloud_regions_from_portal(
        &base,
        [("X-Secret".to_owned(), "cf-discovery-secret".to_owned())],
    )
    .expect_err("plain 404 discovery must fail clearly");
    let rendered = format!("{error} {error:?}");
    assert!(rendered.contains("HTTP 404"), "{rendered}");
    assert!(rendered.contains("not-found-plain"), "{rendered}");
    assert!(!rendered.contains("cf-discovery-secret"), "{rendered}");
    server.join().expect("mock portal");
}

#[test]
fn cloud_token_mapping_verifies_gateway_tickets_and_exchanges_portal_tokens() {
    use hermes_protocol::{
        CloudRegionEndpoint, CloudRegionKind, CredentialKind, OAuthTokens,
        exchange_portal_token_for_agent, map_cloud_tokens_to_gateway_session,
    };

    let tokens = |access: &str, refresh: &str| OAuthTokens {
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        expires_at: 0.0,
        provider: "nous".to_owned(),
        user_id: "user-1".to_owned(),
        login_id: String::new(),
    };

    // Gateway-region tokens are directly verified by minting a socket ticket at the same origin.
    let (base, requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/api/auth/ws-ticket");
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("Bearer gateway-access-secret")
        );
        assert_eq!(
            request.headers.get("x-edge").map(String::as_str),
            Some("edge-secret")
        );
        MockResponse::json(200, r#"{"ticket":"ticket-gw"}"#)
    });
    let region = CloudRegionEndpoint {
        id: "gateway".to_owned(),
        label: "Gateway".to_owned(),
        base_url: base.clone(),
        client_id: String::new(),
        kind: CloudRegionKind::Gateway,
        supports_socket_ticket: true,
    };
    let session = map_cloud_tokens_to_gateway_session(
        &region,
        &base,
        tokens("gateway-access-secret", "gateway-refresh-secret"),
        None,
        [("X-Edge".to_owned(), "edge-secret".to_owned())],
    )
    .expect("gateway session");
    assert_eq!(session.credential_kind(), CredentialKind::OAuth);
    let debug = format!("{session:?}");
    assert!(!debug.contains("gateway-access-secret"));
    assert!(!debug.contains("gateway-refresh-secret"));
    server.join().expect("mock gateway");
    assert_eq!(requests.lock().expect("lock").len(), 1);

    // A gateway/region that cannot mint a socket ticket returns a clear capability error.
    let (base, _requests, server) = spawn_mock(1, |_request| {
        MockResponse::json(404, r#"{"detail":"not found"}"#)
    });
    let no_ticket = CloudRegionEndpoint {
        id: "gateway".to_owned(),
        label: "Regional Gateway".to_owned(),
        base_url: base.clone(),
        client_id: String::new(),
        kind: CloudRegionKind::Gateway,
        supports_socket_ticket: true,
    };
    let error = map_cloud_tokens_to_gateway_session(
        &no_ticket,
        &base,
        tokens("gateway-access-secret", "gateway-refresh-secret"),
        None,
        std::iter::empty::<(String, String)>(),
    )
    .expect_err("missing socket ticket must fail clearly");
    let rendered = format!("{error} {error:?}");
    assert!(
        rendered.contains("does not support gateway socket tickets"),
        "{rendered}"
    );
    assert!(rendered.contains("Regional Gateway"), "{rendered}");
    assert!(!rendered.contains("gateway-access-secret"), "{rendered}");
    assert!(!rendered.contains("gateway-refresh-secret"), "{rendered}");
    server.join().expect("mock gateway");

    // Portal tokens are never replayed directly without a mapping: no agent id -> clear error
    // (no HTTP request is made at all).
    let portal_region = CloudRegionEndpoint {
        id: "nous_portal".to_owned(),
        label: "Nous Portal".to_owned(),
        base_url: "https://portal.example".to_owned(),
        client_id: "hermes-cli".to_owned(),
        kind: CloudRegionKind::Portal,
        supports_socket_ticket: false,
    };
    let error = map_cloud_tokens_to_gateway_session(
        &portal_region,
        "https://gateway.example",
        tokens("portal-access-secret", "portal-refresh-secret"),
        None,
        std::iter::empty::<(String, String)>(),
    )
    .expect_err("portal tokens need an agent mapping");
    let rendered = format!("{error} {error:?}");
    assert!(rendered.contains("Portal tokens"), "{rendered}");
    assert!(rendered.contains("agent id"), "{rendered}");
    assert!(rendered.contains("Gateway region"), "{rendered}");
    assert!(!rendered.contains("portal-access-secret"), "{rendered}");
    assert!(!rendered.contains("portal-refresh-secret"), "{rendered}");

    // Never forward one region's tokens to another gateway host.
    let other = CloudRegionEndpoint {
        id: "eu".to_owned(),
        label: "EU".to_owned(),
        base_url: "https://eu.example".to_owned(),
        client_id: String::new(),
        kind: CloudRegionKind::Gateway,
        supports_socket_ticket: true,
    };
    let error = map_cloud_tokens_to_gateway_session(
        &other,
        "https://gateway.example",
        tokens("gateway-access-secret", "gateway-refresh-secret"),
        None,
        std::iter::empty::<(String, String)>(),
    )
    .expect_err("cross-origin tokens must be refused");
    let rendered = format!("{error} {error:?}");
    assert!(rendered.contains("different gateway host"), "{rendered}");
    assert!(!rendered.contains("gateway-access-secret"), "{rendered}");

    // Portal token with an agent id: RFC 8693 exchange at the Portal, then the minted bearer is
    // used for the target gateway's socket ticket (custom headers attached to both requests).
    let (portal_base, portal_requests, portal_server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/api/oauth/token");
        assert_eq!(
            request.headers.get("x-edge").map(String::as_str),
            Some("edge-secret")
        );
        let form: HashMap<String, String> = url::form_urlencoded::parse(request.body.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(
            form.get("grant_type").map(String::as_str),
            Some(hermes_protocol::PORTAL_TOKEN_EXCHANGE_GRANT)
        );
        assert_eq!(
            form.get("client_id").map(String::as_str),
            Some("hermes-desktop")
        );
        assert_eq!(
            form.get("subject_token").map(String::as_str),
            Some("portal-access-secret")
        );
        assert_eq!(
            form.get("subject_token_type").map(String::as_str),
            Some(hermes_protocol::PORTAL_ACCESS_TOKEN_TYPE)
        );
        assert_eq!(
            form.get("audience").map(String::as_str),
            Some("agent:agent-7")
        );
        MockResponse::json(
            200,
            r#"{"access_token":"agent-bearer-secret","expires_in":3600,"provider":"portal"}"#,
        )
    });
    let (gateway_base, gateway_requests, gateway_server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/api/auth/ws-ticket");
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("Bearer agent-bearer-secret")
        );
        assert_eq!(
            request.headers.get("x-edge").map(String::as_str),
            Some("edge-secret")
        );
        MockResponse::json(200, r#"{"ticket":"ticket-agent"}"#)
    });
    let portal_region = CloudRegionEndpoint {
        base_url: portal_base.clone(),
        ..portal_region
    };
    let session = map_cloud_tokens_to_gateway_session(
        &portal_region,
        &gateway_base,
        tokens("portal-access-secret", "portal-refresh-secret"),
        Some("agent-7"),
        [("X-Edge".to_owned(), "edge-secret".to_owned())],
    )
    .expect("agent gateway session");
    assert_eq!(session.credential_kind(), CredentialKind::OAuth);
    assert_eq!(session.base_url(), gateway_base.trim_end_matches('/'));
    let debug = format!("{session:?}");
    assert!(!debug.contains("agent-bearer-secret"));
    assert!(!debug.contains("portal-access-secret"));
    assert!(!debug.contains("portal-refresh-secret"));
    portal_server.join().expect("mock portal");
    gateway_server.join().expect("mock gateway");
    assert_eq!(portal_requests.lock().expect("lock").len(), 1);
    assert_eq!(gateway_requests.lock().expect("lock").len(), 1);

    // Unsupported token exchange is a clear error, and error details redact the subject token
    // even if the portal echoes it back.
    let (portal_base, _requests, portal_server) = spawn_mock(1, |_request| {
        MockResponse::json(
            404,
            r#"{"error":"unsupported","error_description":"no exchange for portal-access-secret"}"#,
        )
    });
    let error = exchange_portal_token_for_agent(
        &portal_base,
        "portal-access-secret",
        "agent-7",
        std::iter::empty::<(String, String)>(),
    )
    .expect_err("unsupported exchange");
    let rendered = format!("{error} {error:?}");
    assert!(
        rendered.contains("does not support Portal token exchange"),
        "{rendered}"
    );
    assert!(!rendered.contains("portal-access-secret"), "{rendered}");
    portal_server.join().expect("mock portal");

    // A configured region that claims no socket-ticket support fails before any request.
    let no_ticket_region = CloudRegionEndpoint {
        id: "custom".to_owned(),
        label: "Custom Cloud".to_owned(),
        base_url: "https://cloud.example".to_owned(),
        client_id: String::new(),
        kind: CloudRegionKind::Gateway,
        supports_socket_ticket: false,
    };
    let error = map_cloud_tokens_to_gateway_session(
        &no_ticket_region,
        "https://cloud.example",
        tokens("gateway-access-secret", "gateway-refresh-secret"),
        None,
        std::iter::empty::<(String, String)>(),
    )
    .expect_err("no advertised socket ticket support");
    let rendered = format!("{error} {error:?}");
    assert!(
        rendered.contains("does not advertise gateway socket-ticket support"),
        "{rendered}"
    );
    assert!(!rendered.contains("gateway-access-secret"), "{rendered}");
}
