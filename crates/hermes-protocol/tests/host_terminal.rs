//! Host terminal ticket and dial resolution against a mock HTTP gateway (no real gateway needed).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread::JoinHandle;

use hermes_protocol::{
    Endpoint, HostTerminalError, HostTerminalOptions, ProtocolError, host_terminal_dial,
};

struct Mock {
    base: String,
    handle: JoinHandle<String>,
}

/// Serves one request with `status` and `body`, and returns the raw request head it received.
fn serve_once(status: u16, body: &'static str) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock gateway");
    let addr = listener.local_addr().expect("address");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read");
            if line == "\r\n" || line.is_empty() {
                break;
            }
            head.push_str(&line);
        }
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            404 => "Not Found",
            429 => "Too Many Requests",
            _ => "Error",
        };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).expect("write");
        head
    });
    Mock {
        base: format!("http://{addr}/hermes"),
        handle,
    }
}

fn options() -> HostTerminalOptions {
    HostTerminalOptions {
        cols: 80,
        rows: 24,
        ..HostTerminalOptions::default()
    }
}

#[test]
fn remote_token_mints_a_ticket_with_the_header_and_keeps_the_token_out_of_the_url() {
    let mock = serve_once(200, r#"{"ticket":"tkt-1"}"#);
    let endpoint = Endpoint::Remote {
        url: format!("{}/api/ws?edge=1", mock.base),
        token: Some("sekret-token".to_owned()),
        headers: BTreeMap::new(),
    };
    let dial = host_terminal_dial(&endpoint, &options()).expect("dial");
    let head = mock.handle.join().expect("mock thread");

    let request_line = head.lines().next().unwrap_or_default().to_owned();
    assert!(
        request_line.starts_with("POST /hermes/api/webapp/socket-ticket?socket=host-terminal "),
        "{request_line}"
    );
    let lower = head.to_ascii_lowercase();
    assert!(
        lower.contains("x-hermes-session-token: sekret-token"),
        "{head}"
    );

    assert!(dial.url().starts_with("ws://127.0.0.1:"), "{}", dial.url());
    assert!(
        dial.url()
            .ends_with("/hermes/api/host-terminal?edge=1&cols=80&rows=24"),
        "{}",
        dial.url()
    );
    assert!(!dial.url().contains("sekret-token"));
    assert!(!dial.url().contains("tkt-1"));
    assert_eq!(dial.protocols()[0], "hermes-gateway-v1");
    assert_eq!(dial.protocols()[1], "hermes-gateway-ticket.tkt-1");
    let debug = format!("{dial:?}");
    assert!(
        !debug.contains("tkt-1") && !debug.contains("sekret-token"),
        "{debug}"
    );
}

#[test]
fn a_missing_socket_ticket_path_is_unsupported_not_a_generic_failure() {
    let mock = serve_once(404, r#"{"detail":"not found"}"#);
    let endpoint = Endpoint::Remote {
        url: mock.base.clone(),
        token: None,
        headers: BTreeMap::new(),
    };
    let error = host_terminal_dial(&endpoint, &options()).expect_err("unsupported");
    mock.handle.join().expect("mock thread");
    assert!(matches!(
        error,
        ProtocolError::HostTerminal(HostTerminalError::Unsupported)
    ));
}

#[test]
fn a_rejected_session_is_a_sign_in_state() {
    let mock = serve_once(401, "{}");
    let endpoint = Endpoint::Remote {
        url: mock.base.clone(),
        token: Some("wrong".to_owned()),
        headers: BTreeMap::new(),
    };
    let error = host_terminal_dial(&endpoint, &options()).expect_err("sign in");
    mock.handle.join().expect("mock thread");
    assert!(matches!(
        error,
        ProtocolError::HostTerminal(HostTerminalError::SignIn)
    ));
}

#[test]
fn a_busy_gateway_is_retryable() {
    let mock = serve_once(429, "{}");
    let endpoint = Endpoint::Remote {
        url: mock.base.clone(),
        token: None,
        headers: BTreeMap::new(),
    };
    let error = host_terminal_dial(&endpoint, &options()).expect_err("retry");
    mock.handle.join().expect("mock thread");
    assert!(matches!(
        error,
        ProtocolError::HostTerminal(HostTerminalError::Retryable)
    ));
}

#[test]
fn an_unreachable_gateway_is_a_transport_state_with_no_fallback() {
    // Bind then drop to get a port nothing listens on.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let endpoint = Endpoint::Remote {
        url: format!("http://127.0.0.1:{port}"),
        token: None,
        headers: BTreeMap::new(),
    };
    let error = host_terminal_dial(&endpoint, &options()).expect_err("transport");
    assert!(matches!(
        error,
        ProtocolError::HostTerminal(HostTerminalError::Transport)
    ));
}

#[test]
fn local_attach_never_dials_and_reports_unsupported() {
    let endpoint = Endpoint::LocalAttach { hermes_bin: None };
    let error = host_terminal_dial(&endpoint, &options()).expect_err("unsupported");
    assert!(matches!(
        error,
        ProtocolError::HostTerminal(HostTerminalError::Unsupported)
    ));
}
