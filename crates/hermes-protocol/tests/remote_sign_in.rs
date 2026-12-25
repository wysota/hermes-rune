//! HTTP-level tests for remote username/password sign-in and ticket minting, using a local mock
//! gateway that follows the Hermes Webapp auth contract.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use hermes_protocol::{
    OAuthTokens, ProtocolError, import_session_from_cookie_db, list_remote_sessions,
    oauth_session_from_tokens, probe_remote_auth, search_gateway_sessions,
    search_remote_sessions_for_profile, sign_in_remote, sign_in_remote_with_provider,
};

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
    cookies: Vec<String>,
}

impl MockResponse {
    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_owned(),
            cookies: Vec::new(),
        }
    }

    fn cookie(mut self, cookie: &str) -> Self {
        self.cookies.push(cookie.to_owned());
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
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    for cookie in &response.cookies {
        head.push_str(&format!("Set-Cookie: {cookie}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).expect("response head");
    stream
        .write_all(response.body.as_bytes())
        .expect("response body");
}

fn happy_route(request: &RecordedRequest) -> MockResponse {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/hermes/api/status") => {
            MockResponse::json(200, r#"{"auth_required":true,"auth_providers":["basic"]}"#)
        }
        ("GET", "/hermes/api/auth/providers") => MockResponse::json(
            200,
            r#"{"providers":[{"name":"basic","display_name":"Username & Password","supports_password":true}]}"#,
        ),
        ("POST", "/hermes/auth/password-login") => {
            let body: serde_json::Value = serde_json::from_str(&request.body).expect("JSON login");
            assert_eq!(body["provider"], "basic");
            assert_eq!(body["username"], "alice");
            assert_eq!(body["password"], "correct horse");
            assert!(
                !request.headers.contains_key("cookie"),
                "login request must not send cookies"
            );
            MockResponse::json(200, r#"{"ok":true,"next":"/"}"#)
                .cookie("hermes_session_at=test-access; Path=/; HttpOnly; SameSite=Lax")
                .cookie("hermes_session_rt=test-refresh; Path=/; HttpOnly; SameSite=Lax")
        }
        ("POST", "/hermes/api/auth/ws-ticket") => {
            let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
            assert!(
                cookie.contains("hermes_session_at=test-access"),
                "ticket mint must use the session cookie, got {cookie:?}"
            );
            MockResponse::json(200, r#"{"ticket":"ticket-123","ttl_seconds":30}"#)
        }
        ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
            let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
            assert!(
                cookie.contains("hermes_session_at=test-access"),
                "session list must use the session cookie, got {cookie:?}"
            );
            MockResponse::json(
                200,
                r#"{"sessions":[
                    {"id":"rest-1","title":"First REST","source":"desktop","message_count":3,"started_at":10.0,"last_active":20.0},
                    {"id":"rest-2","title":"Second REST","source":"desktop","message_count":1,"started_at":5.0,"last_active":6.0}
                ],"total":24,"limit":40,"offset":0}"#,
            )
        }
        other => MockResponse::json(500, &format!("unexpected route {other:?}")),
    }
}

#[test]
fn probe_then_password_sign_in_then_ticket_with_proxy_prefix() {
    let (base, requests, server) = spawn_mock(5, happy_route);

    let info = probe_remote_auth(&format!("{base}/hermes/")).expect("probe succeeds");
    assert!(info.auth_required);
    assert_eq!(info.base_url, format!("{base}/hermes"));
    assert_eq!(
        info.password_provider().map(|p| p.name.as_str()),
        Some("basic")
    );

    let session = sign_in_remote_with_provider(
        &format!("{base}/hermes/"),
        "basic",
        "alice",
        "correct horse",
    )
    .expect("sign in succeeds");

    let target = session.gateway_target().expect("ticket mint succeeds");
    assert!(
        target.url.starts_with("ws://127.0.0.1:"),
        "url was {}",
        target.url
    );
    assert!(
        target.url.ends_with("/hermes/api/ws?ticket=ticket-123"),
        "unexpected dial target {}",
        target.url
    );
    assert!(target.protocols.is_empty());

    let page = session
        .list_sessions(40, 0)
        .expect("REST session list succeeds");
    assert_eq!(page.total, 24);
    assert_eq!(page.limit, 40);
    assert_eq!(page.offset, 0);
    let ids: Vec<&str> = page.sessions.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["rest-1", "rest-2"]);
    assert_eq!(page.sessions[0].display_title(), "First REST");

    server.join().expect("mock server");
    let requests = requests.lock().expect("lock");
    let paths: Vec<String> = requests
        .iter()
        .map(|request| format!("{} {}", request.method, request.path))
        .collect();
    assert_eq!(
        paths[..4],
        [
            "GET /hermes/api/status",
            "GET /hermes/api/auth/providers",
            "POST /hermes/auth/password-login",
            "POST /hermes/api/auth/ws-ticket",
        ]
    );
    assert_eq!(
        paths[4],
        "GET /hermes/api/sessions?limit=40&offset=0&min_messages=0&archived=exclude&order=recent&exclude_sources=acp,cron,kanban,oneshot,subagent,tool"
    );

    // The password is never part of the session's debug output, and cookies are not logged.
    let debug = format!("{session:?}");
    assert!(!debug.contains("correct horse"));
    assert!(!debug.contains("test-access"));
}

#[test]
fn expired_cookie_is_renewed_with_the_retained_login() {
    let login_calls = Arc::new(AtomicUsize::new(0));
    let ticket_calls = Arc::new(AtomicUsize::new(0));
    let lc = login_calls.clone();
    let tc = ticket_calls.clone();
    let (base, _requests, server) = spawn_mock(5, move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/auth/password-login") => {
                let cookie = request.headers.get("cookie").cloned();
                // The first login has no cookie; the renewal after 401 may still carry the old
                // (now rejected) cookie. Both are fine.
                let _ = cookie;
                let n = lc.fetch_add(1, Ordering::SeqCst);
                MockResponse::json(200, r#"{"ok":true,"next":"/"}"#).cookie(&format!(
                    "hermes_session_at=session-{n}; Path=/; HttpOnly; SameSite=Lax"
                ))
            }
            ("POST", "/api/auth/ws-ticket") => {
                let n = tc.fetch_add(1, Ordering::SeqCst);
                let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
                match n {
                    0 => {
                        assert!(cookie.contains("hermes_session_at=session-0"));
                        MockResponse::json(200, r#"{"ticket":"ticket-1","ttl_seconds":30}"#)
                    }
                    1 => {
                        // Simulate the gateway having restarted with a new signing secret.
                        assert!(cookie.contains("hermes_session_at=session-0"));
                        MockResponse::json(401, r#"{"detail":"Unauthorized"}"#)
                    }
                    _ => {
                        assert!(
                            cookie.contains("hermes_session_at=session-1"),
                            "renewed ticket must use the new cookie, got {cookie:?}"
                        );
                        MockResponse::json(200, r#"{"ticket":"ticket-2","ttl_seconds":30}"#)
                    }
                }
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });

    let session = sign_in_remote_with_provider(&base, "basic", "alice", "correct horse")
        .expect("initial sign-in");
    let first = session.gateway_target().expect("first ticket");
    assert!(first.url.ends_with("ticket=ticket-1"), "url {}", first.url);

    // The second dial finds the cookie rejected and transparently signs in again.
    let second = session.gateway_target().expect("renewed ticket");
    assert!(
        second.url.ends_with("ticket=ticket-2"),
        "url {}",
        second.url
    );
    assert_eq!(login_calls.load(Ordering::SeqCst), 2);
    assert_eq!(ticket_calls.load(Ordering::SeqCst), 3);

    let debug = format!("{session:?}");
    assert!(!debug.contains("correct horse"));
    assert!(!debug.contains("session-1"));

    server.join().expect("mock server");
}

#[test]
fn transient_ticket_failures_are_not_classified_as_auth_failures() {
    let (base, _requests, server) = spawn_mock(2, |request| match request.path.as_str() {
        "/auth/password-login" => {
            MockResponse::json(200, r#"{"ok":true}"#).cookie("hermes_session_at=s; Path=/")
        }
        "/api/auth/ws-ticket" => MockResponse::json(503, r#"{"detail":"gateway restarting"}"#),
        other => MockResponse::json(500, &format!("unexpected route {other}")),
    });
    let session = sign_in_remote_with_provider(&base, "basic", "alice", "secret")
        .expect("initial sign-in succeeds");
    let error = session
        .gateway_target()
        .expect_err("503 must fail the current attempt");
    match error {
        ProtocolError::Transport(message) => {
            assert!(message.contains("503"), "message was {message}");
        }
        other => panic!("expected retryable transport error, got {other:?}"),
    }
    // The retained login was not treated as rejected.
    let debug = format!("{session:?}");
    assert!(debug.contains("StoredLogin"));
    server.join().expect("mock server");
}

#[test]
fn imported_hermes_desktop_cookies_are_sent_to_the_gateway() {
    let db_path = std::env::temp_dir().join(format!(
        "hermes-rune-cookie-import-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create cookie db");
        conn.execute_batch(
            "CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT);
             INSERT INTO cookies VALUES ('127.0.0.1', 'hermes_session_at', 'imported-access');
             INSERT INTO cookies VALUES ('127.0.0.1', 'hermes_session_rt', 'imported-refresh');
             INSERT INTO cookies VALUES ('127.0.0.1', 'hermes_session_provider', 'basic');
             INSERT INTO cookies VALUES ('127.0.0.1', 'unrelated_site_cookie', 'must-not-leak');
             INSERT INTO cookies VALUES ('other.example', 'hermes_session_at', 'wrong-host');",
        )
        .expect("seed cookie db");
    }

    let (base, _requests, server) = spawn_mock(1, |request| {
        let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
        assert!(
            cookie.contains("hermes_session_at=imported-access"),
            "cookie={cookie}"
        );
        assert!(
            cookie.contains("hermes_session_rt=imported-refresh"),
            "cookie={cookie}"
        );
        assert!(!cookie.contains("must-not-leak"));
        assert!(!cookie.contains("wrong-host"));
        MockResponse::json(200, r#"{"ticket":"ticket-imported","ttl_seconds":30}"#)
    });

    let session = import_session_from_cookie_db(Path::new(&db_path), &base)
        .expect("Hermes Desktop cookies imported");
    let target = session
        .gateway_target()
        .expect("ticket mint with imported cookies");
    assert!(
        target.url.ends_with("ticket=ticket-imported"),
        "unexpected target {}",
        target.url
    );
    let debug = format!("{session:?}");
    assert!(!debug.contains("imported-access"));
    assert!(!debug.contains("imported-refresh"));
    assert!(debug.contains("ImportedCookies"));
    assert_eq!(
        session.credential_kind(),
        hermes_protocol::CredentialKind::ImportedCookies
    );

    server.join().expect("mock server");
    let _ = std::fs::remove_file(&db_path);

    // A host with no Hermes session cookies yields no imported session.
    assert!(import_session_from_cookie_db(Path::new(&db_path), &base).is_none());
}

#[test]
fn token_remote_session_list_sends_the_session_token_header() {
    let (base, _requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.path,
            "/api/sessions?limit=40&offset=40&min_messages=0&archived=exclude&order=recent&exclude_sources=acp,cron,kanban,oneshot,subagent,tool"
        );
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("static-token")
        );
        assert!(!request.headers.contains_key("cookie"));
        MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":40}"#)
    });
    let page = list_remote_sessions(&base, Some("static-token"), 40, 40)
        .expect("token REST list succeeds");
    assert_eq!(page.total, 0);
    assert!(page.sessions.is_empty());
    server.join().expect("mock server");
}

#[test]
fn token_remote_session_list_scopes_named_profiles_and_omits_default() {
    let (base, requests, server) = spawn_mock(2, |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("static-token")
        );
        if request.path.contains("profile=programmer") {
            MockResponse::json(
                200,
                r#"{"sessions":[{"id":"local-programmer","title":"Grupowanie zaworów","source":"local","message_count":150}],"total":1,"limit":40,"offset":0}"#,
            )
        } else {
            assert!(
                !request.path.contains("profile="),
                "default list must not send a profile scope: {}",
                request.path
            );
            MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
        }
    });
    let page = hermes_protocol::list_remote_sessions_for_profile(
        &base,
        Some("static-token"),
        40,
        0,
        Some("programmer"),
    )
    .expect("profile-scoped REST list succeeds");
    assert_eq!(page.total, 1);
    assert_eq!(page.sessions[0].id, "local-programmer");
    let default = list_remote_sessions(&base, Some("static-token"), 40, 0)
        .expect("default REST list succeeds");
    assert_eq!(default.total, 0);
    server.join().expect("mock server");
    let paths: Vec<String> = requests
        .lock()
        .expect("lock")
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert!(paths[0].contains("exclude_sources=acp,cron,kanban,oneshot,subagent,tool"));
    assert!(paths[0].ends_with("&profile=programmer"), "{}", paths[0]);
    assert!(!paths[1].contains("profile="), "{}", paths[1]);
}

#[test]
fn password_session_profile_rest_list_uses_cookie_and_profile_scope() {
    let (base, requests, server) = spawn_mock(2, |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/auth/password-login") => {
                MockResponse::json(200, r#"{"ok":true,"next":"/"}"#)
                    .cookie("hermes_session_at=test-access; Path=/; HttpOnly; SameSite=Lax")
            }
            ("GET", path) if path.starts_with("/api/sessions?") => {
                let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
                assert!(cookie.contains("hermes_session_at=test-access"));
                assert!(path.ends_with("&profile=programmer"), "{path}");
                MockResponse::json(
                    200,
                    r#"{"sessions":[{"id":"local-programmer","title":"Programista chat","source":"local","message_count":12}],"total":1,"limit":40,"offset":0}"#,
                )
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let session =
        sign_in_remote_with_provider(&base, "basic", "alice", "secret").expect("sign in succeeds");
    let page = session
        .list_sessions_for_profile(40, 0, Some("programmer"))
        .expect("profile REST list succeeds");
    assert_eq!(page.total, 1);
    assert_eq!(page.sessions[0].display_title(), "Programista chat");
    server.join().expect("mock server");
    let paths: Vec<String> = requests
        .lock()
        .expect("lock")
        .iter()
        .map(|request| request.path.clone())
        .collect();
    assert!(paths[1].starts_with("/api/sessions?limit=40&offset=0"));
    assert!(paths[1].contains("exclude_sources=acp,cron,kanban,oneshot,subagent,tool"));
    assert!(paths[1].ends_with("&profile=programmer"), "{}", paths[1]);
}

#[test]
fn wrong_password_surfaces_a_generic_invalid_credentials_error() {
    let (base, _requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.path, "/auth/password-login");
        MockResponse::json(401, r#"{"detail":"Invalid credentials"}"#)
    });
    let error = sign_in_remote_with_provider(&base, "basic", "alice", "wrong")
        .expect_err("wrong password must fail");
    match error {
        ProtocolError::Auth(message) => assert_eq!(message, "Invalid username or password."),
        other => panic!("expected auth error, got {other:?}"),
    }
    server.join().expect("mock server");
}

#[test]
fn sign_in_remote_reports_when_only_browser_sign_in_is_offered() {
    let (base, _requests, server) = spawn_mock(2, |request| match request.path.as_str() {
        "/api/status" => {
            MockResponse::json(200, r#"{"auth_required":true,"auth_providers":["nous"]}"#)
        }
        "/api/auth/providers" => MockResponse::json(
            200,
            r#"{"providers":[{"name":"nous","display_name":"Nous Research","supports_password":false}]}"#,
        ),
        other => MockResponse::json(500, &format!("unexpected route {other}")),
    });
    let error = sign_in_remote(&base, "alice", "secret").expect_err("no password provider");
    match error {
        ProtocolError::Auth(message) => {
            assert!(message.contains("browser sign-in"), "message was {message}");
            assert!(message.contains("Nous Research"), "message was {message}");
        }
        other => panic!("expected auth error, got {other:?}"),
    }
    server.join().expect("mock server");
}

#[test]
fn open_gateway_probe_skips_provider_discovery() {
    let (base, requests, server) = spawn_mock(1, |request| match request.path.as_str() {
        "/api/status" => MockResponse::json(200, r#"{"auth_required":false}"#),
        other => MockResponse::json(500, &format!("unexpected route {other}")),
    });
    let info = probe_remote_auth(&base).expect("probe succeeds");
    assert!(!info.auth_required);
    assert!(info.providers.is_empty());
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 1);
}

#[test]
fn password_sign_in_validates_empty_fields_before_any_request() {
    let error = sign_in_remote_with_provider("http://127.0.0.1:1", "basic", " ", "")
        .expect_err("empty fields refused");
    match error {
        ProtocolError::Auth(message) => assert!(message.contains("both username and password")),
        other => panic!("expected auth error, got {other:?}"),
    }
}

#[test]
fn local_sessions_refuse_a_non_loopback_api_origin() {
    let access = hermes_protocol::LocalGatewayAccess {
        api_origin: "http://192.0.2.10:9119".to_owned(),
        profile_id: "/tmp/hermes-home".to_owned(),
        instance_id: "inst-1".to_owned(),
        control_home: None,
    };
    let error = hermes_protocol::list_local_gateway_sessions(&access, None, 40, 0)
        .expect_err("non-loopback local origin must be refused");
    assert!(error.to_string().contains("loopback"), "error was {error}");
}

#[cfg(unix)]
fn unique_private_home(label: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "hermes-rune-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("temp home");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("private home");
    dir
}

#[cfg(unix)]
#[test]
fn local_native_http_tickets_authorize_each_paginated_session_request() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let home = unique_private_home("local-rest");
    let home_text = home.to_string_lossy().into_owned();
    let socket = home.join("gateway.sock");
    let control = UnixListener::bind(&socket).expect("bind control socket");
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
        .expect("private socket");
    let control_home = home_text.clone();
    let control_server = std::thread::spawn(move || {
        for index in 0..2 {
            let (mut stream, _) = control.accept().expect("accept control");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("control timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("clone control"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("control request line");
            let request: serde_json::Value =
                serde_json::from_str(line.trim()).expect("control request JSON");
            assert_eq!(request["protocol"], 1);
            assert_eq!(request["id"], 1);
            assert_eq!(request["verb"], "session-ticket");
            assert_eq!(request["params"]["profile_id"], control_home);
            assert_eq!(request["params"]["instance_id"], "inst-local");
            assert_eq!(request["params"]["purpose"], "native-http");
            assert!(request["params"].get("scope").is_none());
            let reply = serde_json::json!({
                "ok": true,
                "protocol": 1,
                "id": 1,
                "result": {
                    "ticket": format!("native-ticket-{}", index + 1),
                    "expires_in_seconds": 30,
                    "instance_id": "inst-local",
                    "profile_id": control_home,
                    "runtime_protocol": 1
                }
            });
            stream
                .write_all(format!("{reply}\n").as_bytes())
                .expect("control reply");
        }
    });
    let (base, requests, http_server) = spawn_mock(2, move |request| {
        assert_eq!(request.method, "GET");
        assert!(!request.headers.contains_key("cookie"));
        assert!(!request.headers.contains_key("x-hermes-session-token"));
        if request.path.contains("offset=0") {
            assert_eq!(
                request
                    .headers
                    .get("x-hermes-gateway-ticket")
                    .map(String::as_str),
                Some("native-ticket-1")
            );
            MockResponse::json(
                200,
                r#"{"sessions":[{"id":"local-1","title":"Local REST","source":"desktop","message_count":4,"last_active":9.0}],"total":2,"limit":1,"offset":0}"#,
            )
        } else {
            assert!(request.path.contains("offset=1"), "{}", request.path);
            assert_eq!(
                request
                    .headers
                    .get("x-hermes-gateway-ticket")
                    .map(String::as_str),
                Some("native-ticket-2")
            );
            MockResponse::json(
                200,
                r#"{"sessions":[{"id":"local-2","title":"Second local","source":"desktop","message_count":1,"last_active":8.0}],"total":2,"limit":1,"offset":1}"#,
            )
        }
    });
    let access = hermes_protocol::LocalGatewayAccess {
        api_origin: base,
        profile_id: home_text,
        instance_id: "inst-local".to_owned(),
        control_home: None,
    };
    let first = hermes_protocol::list_local_gateway_sessions(&access, None, 1, 0)
        .expect("first local REST page");
    assert_eq!(first.total, 2);
    assert_eq!(first.sessions[0].id, "local-1");
    let second = hermes_protocol::list_local_gateway_sessions(&access, None, 1, 1)
        .expect("second local REST page");
    assert_eq!(second.sessions[0].id, "local-2");
    control_server.join().expect("control server");
    http_server.join().expect("http server");
    assert_eq!(requests.lock().expect("lock").len(), 2);
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(unix)]
#[test]
fn local_native_ticket_supports_a_profile_and_validated_pointer_socket() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let home = unique_private_home("pointer-home");
    let runtime = unique_private_home("pointer-target");
    let hash = "0123456789abcdef";
    let target_dir = runtime.join(format!("hermes-gw-{hash}"));
    std::fs::create_dir_all(&target_dir).expect("target dir");
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700))
        .expect("private target dir");
    let socket = target_dir.join("control.sock");
    let control = UnixListener::bind(&socket).expect("bind pointer target");
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
        .expect("private socket");
    let pointer = home.join("gateway.sock.path");
    std::fs::write(&pointer, socket.to_string_lossy().as_bytes()).expect("pointer");
    std::fs::set_permissions(&pointer, std::fs::Permissions::from_mode(0o600))
        .expect("private pointer");
    let profile_home = home.join("profiles/karolina");
    let profile_text = profile_home.to_string_lossy().into_owned();
    let expected_profile = profile_text.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = control.accept().expect("accept control");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("request");
        let request: serde_json::Value = serde_json::from_str(line.trim()).expect("JSON");
        assert_eq!(request["params"]["profile_id"], expected_profile);
        assert_eq!(request["params"]["purpose"], "native-http");
        let reply = serde_json::json!({
            "ok": true,
            "protocol": 1,
            "id": 1,
            "result": {
                "ticket": "pointer-ticket",
                "instance_id": "inst-pointer",
                "profile_id": expected_profile,
                "runtime_protocol": 1
            }
        });
        stream
            .write_all(format!("{reply}\n").as_bytes())
            .expect("reply");
    });
    let access = hermes_protocol::LocalGatewayAccess {
        api_origin: "http://127.0.0.1:9119".to_owned(),
        profile_id: "unused-control-home".to_owned(),
        instance_id: "inst-pointer".to_owned(),
        control_home: Some(home.to_string_lossy().into_owned()),
    };
    let ticket = hermes_protocol::mint_local_native_ticket(&access, Some(&profile_text))
        .expect("pointer ticket");
    assert_eq!(ticket, "pointer-ticket");
    server.join().expect("server");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&runtime);
}

#[test]
fn profile_rest_request_sends_token_and_json_bodies() {
    let (base, requests, server) = spawn_mock(2, |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("PATCH", "/api/profiles/research") => {
                assert_eq!(
                    request
                        .headers
                        .get("x-hermes-session-token")
                        .map(String::as_str),
                    Some("static-token")
                );
                let body: serde_json::Value =
                    serde_json::from_str(&request.body).expect("JSON body");
                assert_eq!(body, serde_json::json!({"new_name": "scout"}));
                MockResponse::json(
                    200,
                    r#"{"ok":true,"name":"scout","path":"/home/agent/.hermes/profiles/scout"}"#,
                )
            }
            ("DELETE", "/api/profiles/scout") => {
                assert_eq!(
                    request
                        .headers
                        .get("x-hermes-session-token")
                        .map(String::as_str),
                    Some("static-token")
                );
                assert!(request.body.is_empty(), "DELETE must send no body");
                MockResponse::json(200, r#"{"ok":true,"removed":"scout"}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let endpoint = hermes_protocol::Endpoint::Remote {
        url: base.clone(),
        token: Some("static-token".to_owned()),
        headers: Default::default(),
    };
    let renamed = hermes_protocol::profile_rest_request(
        &endpoint,
        None,
        None,
        "PATCH",
        "/api/profiles/research",
        Some(&serde_json::json!({"new_name": "scout"})),
    )
    .expect("rename succeeds");
    assert_eq!(renamed["name"], "scout");
    let deleted = hermes_protocol::profile_rest_request(
        &endpoint,
        None,
        None,
        "DELETE",
        "/api/profiles/scout",
        None,
    )
    .expect("delete succeeds");
    assert_eq!(deleted["ok"], true);
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 2);
}

#[test]
fn profile_rest_request_renews_an_expired_cookie_session() {
    let login_calls = Arc::new(AtomicUsize::new(0));
    let patch_calls = Arc::new(AtomicUsize::new(0));
    let lc = login_calls.clone();
    let pc = patch_calls.clone();
    let (base, _requests, server) = spawn_mock(4, move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/auth/password-login") => {
                let n = lc.fetch_add(1, Ordering::SeqCst);
                MockResponse::json(200, r#"{"ok":true,"next":"/"}"#).cookie(&format!(
                    "hermes_session_at=renewed-{n}; Path=/; HttpOnly; SameSite=Lax"
                ))
            }
            ("PATCH", "/api/profiles/research") => {
                let n = pc.fetch_add(1, Ordering::SeqCst);
                let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
                if n == 0 {
                    assert!(cookie.contains("hermes_session_at=renewed-0"));
                    MockResponse::json(401, r#"{"detail":"Unauthorized"}"#)
                } else {
                    assert!(cookie.contains("hermes_session_at=renewed-1"));
                    let body: serde_json::Value =
                        serde_json::from_str(&request.body).expect("JSON body");
                    assert_eq!(body, serde_json::json!({"new_name": "scout"}));
                    MockResponse::json(200, r#"{"ok":true,"display_name":"Scout"}"#)
                }
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let session = sign_in_remote_with_provider(&base, "basic", "alice", "correct horse")
        .expect("initial sign-in");
    let endpoint = hermes_protocol::Endpoint::RemoteSignIn {
        session: Arc::new(session),
    };
    let response = hermes_protocol::profile_rest_request(
        &endpoint,
        None,
        None,
        "PATCH",
        "/api/profiles/research",
        Some(&serde_json::json!({"new_name": "scout"})),
    )
    .expect("renewed profile request succeeds");
    assert_eq!(response["display_name"], "Scout");
    assert_eq!(login_calls.load(Ordering::SeqCst), 2);
    assert_eq!(patch_calls.load(Ordering::SeqCst), 2);
    server.join().expect("mock server");
}

#[test]
fn probe_reports_oauth_only_gateway_and_native_flow() {
    let (base, requests, server) = spawn_mock(2, |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/status") => MockResponse::json(
                200,
                r#"{"auth_required":true,"auth_flows":["native_pkce"]}"#,
            ),
            ("GET", "/api/auth/providers") => MockResponse::json(
                200,
                r#"{"providers":[
                    {"name":"basic","display_name":"Password","supports_password":true},
                    {"name":"nous","display_name":"Nous Portal","supports_password":false,"supports_oauth":true,"login_url":"https://gateway/auth/native/authorize"}
                ]}"#,
            ),
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let info = probe_remote_auth(&base).expect("probe succeeds");
    assert!(info.auth_required);
    assert_eq!(info.auth_flows, ["native_pkce"]);
    assert!(info.supports_native_oauth());
    assert!(info.supports_interactive_sign_in());
    assert_eq!(
        info.oauth_provider().map(|provider| provider.name.as_str()),
        Some("nous")
    );
    assert_eq!(
        info.oauth_provider().map(|provider| provider.label()),
        Some("Nous Portal")
    );
    assert_eq!(
        info.oauth_provider()
            .and_then(|provider| provider.login_url.as_deref()),
        Some("https://gateway/auth/native/authorize")
    );
    assert_eq!(
        info.password_provider()
            .map(|provider| provider.name.as_str()),
        Some("basic")
    );
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 2);
}

#[test]
fn password_session_reports_its_credential_kind_and_redacts_debug() {
    let (base, _requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/auth/password-login");
        MockResponse::json(200, r#"{"ok":true}"#)
            .cookie("hermes_session_at=session-secret; Path=/; HttpOnly")
    });
    let session = sign_in_remote_with_provider(&base, "basic", "alice", "super-secret-password")
        .expect("password sign-in");
    assert_eq!(
        session.credential_kind(),
        hermes_protocol::CredentialKind::Password
    );
    let debug = format!("{session:?}");
    assert!(debug.contains("Password"));
    assert!(!debug.contains("super-secret-password"));
    assert!(!debug.contains("session-secret"));
    server.join().expect("mock server");
}

#[test]
fn profile_config_rest_reads_and_writes_scoped_partial_documents() {
    let (base, requests, server) = spawn_mock(2, |request| {
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("static-token")
        );
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/config?profile=research") => MockResponse::json(
                200,
                r#"{"display":{"personality":"default","show_reasoning":true},"memory":{"memory_enabled":true}}"#,
            ),
            ("PUT", "/api/config?profile=research") => {
                let body: serde_json::Value =
                    serde_json::from_str(&request.body).expect("JSON body");
                assert_eq!(
                    body,
                    serde_json::json!({
                        "config": {
                            "display": {"personality": "concise"},
                            "memory": {"memory_enabled": false}
                        }
                    })
                );
                MockResponse::json(200, r#"{"ok":true}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let endpoint = hermes_protocol::Endpoint::Remote {
        url: base.clone(),
        token: Some("static-token".to_owned()),
        headers: Default::default(),
    };
    let config = hermes_protocol::profile_rest_request(
        &endpoint,
        None,
        None,
        "GET",
        "/api/config?profile=research",
        None,
    )
    .expect("config read succeeds");
    assert_eq!(config["display"]["personality"], "default");
    let partial = serde_json::json!({
        "config": {
            "display": {"personality": "concise"},
            "memory": {"memory_enabled": false}
        }
    });
    let saved = hermes_protocol::profile_rest_request(
        &endpoint,
        None,
        None,
        "PUT",
        "/api/config?profile=research",
        Some(&partial),
    )
    .expect("config write succeeds");
    assert_eq!(saved["ok"], true);
    server.join().expect("mock server");
    assert_eq!(requests.lock().expect("lock").len(), 2);
}

#[test]
fn header_protected_password_login_renews_expired_cookie_and_mints_ticket() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let login_calls = Arc::new(AtomicUsize::new(0));
    let ticket_calls = Arc::new(AtomicUsize::new(0));
    let lc = login_calls.clone();
    let tc = ticket_calls.clone();
    let (base, requests, server) = spawn_mock(5, move |request| {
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
            ("POST", "/hermes/auth/password-login") => {
                let n = lc.fetch_add(1, Ordering::SeqCst);
                MockResponse::json(200, r#"{"ok":true}"#).cookie(&format!(
                    "hermes_session_at=protected-session-{n}; Path=/; HttpOnly; SameSite=Lax"
                ))
            }
            ("POST", "/hermes/api/auth/ws-ticket") => {
                let n = tc.fetch_add(1, Ordering::SeqCst);
                let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
                match n {
                    0 => {
                        assert!(cookie.contains("protected-session-0"));
                        // Force transparent re-authentication through the retained login.
                        MockResponse::json(401, r#"{"detail":"expired"}"#)
                    }
                    _ => {
                        assert!(cookie.contains("protected-session-1"));
                        MockResponse::json(200, r#"{"ticket":"protected-ticket","ttl_seconds":30}"#)
                    }
                }
            }
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
                assert!(cookie.contains("protected-session-1"));
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });

    let session = hermes_protocol::sign_in_remote_with_provider_with_headers(
        &format!("{base}/hermes"),
        "basic",
        "alice",
        "correct horse",
        [
            ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
            ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
        ],
    )
    .expect("password login sends connection headers");
    let target = session
        .gateway_target()
        .expect("reauth and ticket mint send connection headers");
    assert!(target.url.ends_with("ticket=protected-ticket"));
    let page = session.list_sessions(40, 0).expect("REST sends headers");
    assert_eq!(page.total, 0);
    assert_eq!(login_calls.load(Ordering::SeqCst), 2);
    assert_eq!(ticket_calls.load(Ordering::SeqCst), 2);
    assert_eq!(requests.lock().expect("lock").len(), 5);
    server.join().expect("mock server");
}

#[test]
fn header_protected_imported_cookies_mint_ticket_and_list_sessions() {
    let db_path = std::env::temp_dir().join(format!(
        "hermes-rune-cookie-header-import-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    {
        let conn = rusqlite::Connection::open(&db_path).expect("create cookie db");
        conn.execute_batch(
            "CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT);
             INSERT INTO cookies VALUES ('127.0.0.1', 'hermes_session_at', 'imported-access');
             INSERT INTO cookies VALUES ('127.0.0.1', 'hermes_session_rt', 'imported-refresh');",
        )
        .expect("seed cookie db");
    }

    let (base, requests, server) = spawn_mock(2, |request| {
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
        let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
        assert!(
            cookie.contains("hermes_session_at=imported-access"),
            "cookie={cookie}"
        );
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/hermes/api/auth/ws-ticket") => MockResponse::json(
                200,
                r#"{"ticket":"ticket-import-protected","ttl_seconds":30}"#,
            ),
            ("GET", path) if path.starts_with("/hermes/api/sessions?") => {
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });

    let session = hermes_protocol::import_session_from_cookie_db_with_headers(
        Path::new(&db_path),
        &format!("{base}/hermes"),
        [
            ("CF-Access-Client-Id".to_owned(), "cf-id".to_owned()),
            ("CF-Access-Client-Secret".to_owned(), "cf-secret".to_owned()),
        ],
    )
    .expect("imported cookies with headers");
    let target = session.gateway_target().expect("ticket sends headers");
    assert!(target.url.ends_with("ticket=ticket-import-protected"));
    session.list_sessions(40, 0).expect("REST sends headers");
    assert_eq!(requests.lock().expect("lock").len(), 2);
    server.join().expect("mock server");
    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn session_search_rest_uses_password_cookie_and_renews_expired_session() {
    let login_calls = Arc::new(AtomicUsize::new(0));
    let search_calls = Arc::new(AtomicUsize::new(0));
    let lc = login_calls.clone();
    let sc = search_calls.clone();
    let (base, requests, server) = spawn_mock(4, move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/auth/password-login") => {
                let n = lc.fetch_add(1, Ordering::SeqCst);
                MockResponse::json(200, r#"{"ok":true}"#)
                    .cookie(&format!("hermes_session_at=valid-{n}; Path=/"))
            }
            ("GET", path)
                if path.starts_with(
                    "/api/sessions/search?q=rollback+notes&limit=10&profile=worker",
                ) =>
            {
                let n = sc.fetch_add(1, Ordering::SeqCst);
                let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
                if n == 0 {
                    assert!(cookie.contains("hermes_session_at=valid-0"));
                    MockResponse::json(401, r#"{"detail":"expired"}"#)
                } else {
                    assert!(cookie.contains("hermes_session_at=valid-1"));
                    MockResponse::json(
                        200,
                        r#"{"results":[{"id":"s1","title":"Deploy notes","snippet":"rollback","source":"cli","model":"claude","last_active":12.0}]}"#,
                    )
                }
            }
            other => MockResponse::json(500, &format!("unexpected route {other:?}")),
        }
    });
    let session = sign_in_remote_with_provider(&base, "basic", "alice", "correct horse")
        .expect("initial sign-in");
    let result = session
        .search_sessions("rollback notes", 10, Some("worker"))
        .expect("search succeeds after renewing expired cookie");
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].id, "s1");
    assert_eq!(result.results[0].title, "Deploy notes");
    assert_eq!(result.results[0].snippet, "rollback");
    server.join().expect("mock server");
    assert_eq!(login_calls.load(Ordering::SeqCst), 2);
    assert_eq!(search_calls.load(Ordering::SeqCst), 2);
    assert_eq!(requests.lock().expect("lock").len(), 4);
}

#[test]
fn session_search_rest_supports_oauth_bearer_and_custom_headers() {
    let (base, _requests, server) = spawn_mock(1, |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/api/sessions/search?q=fiszki&limit=25");
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("Bearer access-search")
        );
        assert_eq!(
            request
                .headers
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("cf-id")
        );
        MockResponse::json(
            200,
            r#"{"results":[{"session_id":"s2","snippet":"fiszki","role":"user","source":"desktop"}]}"#,
        )
    });
    let tokens = OAuthTokens {
        access_token: "access-search".to_owned(),
        refresh_token: "refresh-search".to_owned(),
        expires_at: 9_999_999_999.0,
        provider: "nous".to_owned(),
        user_id: "u1".to_owned(),
        login_id: "l1".to_owned(),
    };
    let session = oauth_session_from_tokens(&base, tokens)
        .expect("oauth session")
        .with_headers([("CF-Access-Client-Id".to_owned(), "cf-id".to_owned())])
        .expect("headers");
    let result = session
        .search_sessions("fiszki", 25, Some("default"))
        .expect("search");
    assert_eq!(result.results[0].session_id(), "s2");
    server.join().expect("mock server");
}

#[test]
fn session_search_rest_static_token_headers_and_error_classification() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let (base, _requests, server) = spawn_mock(3, move |request| {
        let n = counter.fetch_add(1, Ordering::SeqCst);
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("static-token")
        );
        assert_eq!(
            request.headers.get("x-proxy-tag").map(String::as_str),
            Some("proxy")
        );
        match n {
            0 => {
                assert_eq!(
                    request.path,
                    "/api/sessions/search?q=deploy&limit=5&profile=ops"
                );
                MockResponse::json(200, r#"{"results":[]}"#)
            }
            1 => MockResponse::json(404, r#"{"detail":"no route"}"#),
            _ => MockResponse::json(503, r#"{"detail":"restarting"}"#),
        }
    });
    let headers = vec![("X-Proxy-Tag".to_owned(), "proxy".to_owned())];
    let empty = search_remote_sessions_for_profile(
        &base,
        Some("static-token"),
        headers.clone(),
        "deploy",
        5,
        Some("ops"),
    )
    .expect("empty result is still a successful answer");
    assert!(empty.results.is_empty());

    let not_found = search_remote_sessions_for_profile(
        &base,
        Some("static-token"),
        headers.clone(),
        "deploy",
        5,
        None,
    )
    .expect_err("404 means the endpoint is unavailable");
    match not_found {
        ProtocolError::Rejected(message) => {
            assert!(
                message.contains("does not provide session search"),
                "message={message}"
            )
        }
        other => panic!("expected rejection, got {other:?}"),
    }
    let unavailable = search_remote_sessions_for_profile(
        &base,
        Some("static-token"),
        headers,
        "deploy",
        5,
        Some("ops"),
    )
    .expect_err("503 is retryable transport, not an empty result");
    assert!(matches!(unavailable, ProtocolError::Transport(_)));
    server.join().expect("mock server");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn search_gateway_sessions_dispatches_token_remote_and_local_metadata_errors() {
    let (base, _requests, server) = spawn_mock(1, |request| {
        assert_eq!(
            request.path,
            "/api/sessions/search?q=archive&limit=12&profile=ops"
        );
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("deploy-token")
        );
        assert_eq!(
            request.headers.get("x-team").map(String::as_str),
            Some("platform")
        );
        MockResponse::json(
            200,
            r#"{"results":[{"id":"starred","title":"Archived chat"}]}"#,
        )
    });
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("X-Team".to_owned(), "platform".to_owned());
    let endpoint = hermes_protocol::Endpoint::Remote {
        url: base,
        token: Some("deploy-token".to_owned()),
        headers,
    };
    let result = search_gateway_sessions(&endpoint, None, None, "archive", 12, Some("ops"))
        .expect("remote endpoint dispatch");
    assert_eq!(result.results[0].id, "starred");
    server.join().expect("mock server");

    let local = hermes_protocol::Endpoint::LocalAttach { hermes_bin: None };
    let error = search_gateway_sessions(&local, None, None, "archive", 12, None)
        .expect_err("local attach needs HTTP metadata");
    assert!(error.to_string().contains("HTTP access metadata"));
    assert!(
        error.is_session_search_unavailable(),
        "missing local metadata must fall back to local filtering: {error}"
    );

    let bogus_access = hermes_protocol::LocalGatewayAccess {
        api_origin: "http://127.0.0.1:1".to_owned(),
        profile_id: "default".to_owned(),
        instance_id: "test".to_owned(),
        control_home: Some("/nonexistent/hermes-rune-search-test-home".to_owned()),
    };
    let error = search_gateway_sessions(&local, Some(&bogus_access), None, "archive", 12, None)
        .expect_err("local ticket mint fails without a control socket");
    assert!(
        error.is_session_search_unavailable(),
        "local ticket failure must fall back to local filtering: {error}"
    );
}

#[test]
fn archive_list_and_fenced_restore_helpers_use_profile_scoped_rest_and_hide_tokens() {
    use hermes_protocol::{
        archived_session_list_path, parse_restore_snapshot, profile_rest_request,
        restore_session_patch_body, restore_session_patch_path, restore_session_snapshot_path,
    };

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_mock = calls.clone();
    let (base, _requests, server) = spawn_mock(5, move |request| {
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("secret-token")
        );
        let index = calls_for_mock.fetch_add(1, Ordering::SeqCst);
        match (index, request.method.as_str(), request.path.as_str()) {
            (0, "GET", path)
                if path.starts_with(
                    "/api/sessions?limit=40&offset=0&min_messages=0&archived=only",
                ) =>
            {
                assert!(path.contains("profile=work"));
                MockResponse::json(200, r#"{"sessions":[],"total":0,"limit":40,"offset":0}"#)
            }
            (1, "GET", "/api/sessions/s1/mutation-snapshot?profile=work") => MockResponse::json(
                200,
                r#"{"exists":true,"runtime_revision":5,"runtime_generation":2}"#,
            ),
            (2, "PATCH", "/api/sessions/s1?profile=work") => {
                let body: serde_json::Value =
                    serde_json::from_str(&request.body).expect("patch body");
                assert_eq!(body["archived"], false);
                assert_eq!(body["request_id"], "restore-1");
                assert_eq!(body["expected_revision"], 5);
                assert_eq!(body["expected_generation"], 2);
                assert_eq!(body["profile"], "work");
                MockResponse::json(200, r#"{"ok":true}"#)
            }
            (3, "GET", "/api/sessions/s2/mutation-snapshot?profile=work") => MockResponse::json(
                200,
                r#"{"exists":true,"runtime_revision":6,"runtime_generation":3}"#,
            ),
            (4, "PATCH", "/api/sessions/s2?profile=work") => {
                MockResponse::json(409, r#"{"detail":"revision_conflict"}"#)
            }
            other => MockResponse::json(500, &format!("unexpected archive request {other:?}")),
        }
    });
    let endpoint = hermes_protocol::Endpoint::Remote {
        url: base,
        token: Some("secret-token".to_owned()),
        headers: Default::default(),
    };
    let list_path = archived_session_list_path(40, 0, Some("work"));
    let paginated: hermes_protocol::PaginatedSessions = serde_json::from_value(
        profile_rest_request(&endpoint, None, None, "GET", &list_path, None).expect("archive list"),
    )
    .expect("parse archive list");
    assert_eq!(paginated.total, 0);

    let snapshot_path = restore_session_snapshot_path("s1", Some("work"));
    let snapshot =
        profile_rest_request(&endpoint, None, None, "GET", &snapshot_path, None).expect("snapshot");
    let parsed = parse_restore_snapshot(&snapshot).expect("valid snapshot");
    let body = restore_session_patch_body(Some("work"), parsed, "restore-1");
    profile_rest_request(
        &endpoint,
        None,
        None,
        "PATCH",
        &restore_session_patch_path("s1", Some("work")),
        Some(&body),
    )
    .expect("restore patch");

    let snapshot_path = restore_session_snapshot_path("s2", Some("work"));
    let snapshot = profile_rest_request(&endpoint, None, None, "GET", &snapshot_path, None)
        .expect("second snapshot");
    let parsed = parse_restore_snapshot(&snapshot).expect("second valid snapshot");
    let body = restore_session_patch_body(Some("work"), parsed, "restore-2");
    let error = profile_rest_request(
        &endpoint,
        None,
        None,
        "PATCH",
        &restore_session_patch_path("s2", Some("work")),
        Some(&body),
    )
    .expect_err("409 must fail");
    assert!(error.to_string().contains("409"), "{error}");
    assert!(!error.to_string().contains("secret-token"));
    assert!(!format!("{error:?}").contains("secret-token"));
    server.join().expect("mock server");
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[test]
fn workspace_fs_helpers_encode_profile_and_parse_mock_http() {
    use hermes_protocol::{Endpoint, fetch_workspace_file_preview, fetch_workspace_listing};

    let (base, requests, server) = spawn_mock(2, move |request| {
        assert_eq!(request.method, "GET");
        assert_eq!(
            request
                .headers
                .get("x-hermes-session-token")
                .map(String::as_str),
            Some("workspace-token")
        );
        if request.path.starts_with("/api/fs/list?") {
            assert!(
                request.path.contains("path=%2Fwork%2Fproject%2Fsrc"),
                "{}",
                request.path
            );
            assert!(request.path.contains("profile=work"), "{}", request.path);
            MockResponse::json(
                200,
                r#"{"entries":[{"name":"src","path":"/work/project/src","isDirectory":true},{"name":"main.rs","path":"/work/project/src/main.rs","isDirectory":false}]}"#,
            )
        } else if request.path.starts_with("/api/fs/read-text?") {
            assert!(
                request
                    .path
                    .contains("path=%2Fwork%2Fproject%2Fsrc%2Fmain.rs"),
                "{}",
                request.path
            );
            assert!(request.path.contains("profile=work"), "{}", request.path);
            assert!(
                request.path.contains("session_id=sess-1"),
                "{}",
                request.path
            );
            MockResponse::json(
                200,
                r#"{"binary":false,"byteSize":12,"language":"rust","mimeType":"text/plain","path":"/work/project/src/main.rs","text":"fn main() {}","truncated":false}"#,
            )
        } else {
            MockResponse::json(500, "unexpected")
        }
    });
    let endpoint = Endpoint::Remote {
        url: base,
        token: Some("workspace-token".to_owned()),
        headers: Default::default(),
    };
    let listing = fetch_workspace_listing(&endpoint, None, None, "/work/project", "src", "work")
        .expect("workspace listing");
    assert_eq!(listing.entries.len(), 2);
    assert!(listing.entries[0].is_directory);
    assert_eq!(listing.entries[1].name, "main.rs");
    let preview = fetch_workspace_file_preview(
        &endpoint,
        None,
        None,
        "/work/project",
        "src/main.rs",
        "work",
        Some("sess-1"),
    )
    .expect("file preview");
    assert_eq!(preview.language, "rust");
    assert_eq!(preview.text, "fn main() {}");
    assert_eq!(preview.byte_size, 12);
    let error =
        fetch_workspace_listing(&endpoint, None, None, "/work/project", "../escape", "work")
            .expect_err("traversal must be rejected before any HTTP call");
    assert!(
        error.to_string().contains("escapes the project root"),
        "{error}"
    );
    assert!(!error.to_string().contains("workspace-token"));
    server.join().expect("mock gateway");
    assert_eq!(requests.lock().expect("lock").len(), 2);
}
