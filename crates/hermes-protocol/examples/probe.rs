//! Headless connectivity check: `cargo run -p hermes-protocol --example probe -- [--url URL --token T]`.
//! Prints only non-secret session metadata and never logs tickets or tokens.

use hermes_protocol::{
    ClientIdentity, Endpoint, GatewayClient, ProjectsTreeResult, flatten_project_sessions,
    redact_url, resolve_target,
};
use serde_json::json;

fn main() {
    let mut url = None;
    let mut token = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--token" => token = args.next(),
            other => {
                eprintln!("unknown argument: {other}\nusage: probe [--url URL --token TOKEN]");
                std::process::exit(2);
            }
        }
    }
    if let Some(remote) = url.as_deref()
        && token.is_none()
    {
        match hermes_protocol::probe_remote_auth(remote) {
            Ok(info) if info.auth_required => {
                println!(
                    "remote {}: sign-in required (providers: {})",
                    info.display_host,
                    info.provider_names()
                );
                eprintln!(
                    "Pass --token to probe, use the `remote_sign_in` example with username/password, or run `hermes-rune --url <URL>` to sign in interactively."
                );
                return;
            }
            Ok(info) => eprintln!("remote {}: no sign-in required", info.display_host),
            Err(error) => {
                eprintln!("remote probe failed: {error}");
                std::process::exit(1);
            }
        }
    }
    let endpoint = match url {
        Some(url) => Endpoint::Remote {
            url,
            token,
            headers: Default::default(),
        },
        None => Endpoint::LocalAttach { hermes_bin: None },
    };
    let target = resolve_target(&endpoint).unwrap_or_else(|error| {
        eprintln!("attach failed: {error}");
        std::process::exit(1);
    });
    eprintln!(
        "dialing {} ({})",
        target.display_host,
        redact_url(&target.url)
    );
    let mut connection =
        GatewayClient::connect(target, ClientIdentity::default()).unwrap_or_else(|error| {
            eprintln!("connect failed: {error}");
            std::process::exit(1);
        });
    let _notices = connection.take_notices();
    let value = connection
        .client
        .request("projects.tree", json!({}))
        .unwrap_or_else(|error| {
            eprintln!("projects.tree failed: {error}");
            std::process::exit(1);
        });
    let tree: ProjectsTreeResult = serde_json::from_value(value).unwrap_or_else(|error| {
        eprintln!("projects.tree result did not match the contract: {error}");
        std::process::exit(1);
    });
    let rows = flatten_project_sessions(&tree, 10);
    println!(
        "connected: {} server requests supported, {} session(s) found, showing {}",
        connection.capabilities.server_requests.len(),
        rows.len(),
        rows.len().min(5)
    );
    for row in rows.iter().take(5) {
        println!(
            "- {} [{}] ({})",
            row.display_title(),
            if row.source.is_empty() {
                "unknown"
            } else {
                &row.source
            },
            row.id
        );
    }
    connection.join();
}
