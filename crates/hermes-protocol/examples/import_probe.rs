//! Diagnostic: try to reuse the Hermes Desktop sign-in cookies for a remote URL.
//! `cargo run -q -p hermes-protocol --example import_probe -- --url http://host:9120`
//! Prints only non-secret status (never cookie values or tickets).

use std::sync::Arc;

use hermes_protocol::{
    ClientIdentity, Endpoint, GatewayClient, ProjectsTreeResult, flatten_project_sessions,
    import_hermes_session, redact_url, resolve_target,
};
use serde_json::json;

fn main() {
    let mut url = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--url" {
            url = args.next();
        } else {
            eprintln!("usage: import_probe --url URL");
            std::process::exit(2);
        }
    }
    let url = url.unwrap_or_else(|| {
        eprintln!("usage: import_probe --url URL");
        std::process::exit(2);
    });
    let Some(session) = import_hermes_session(&url) else {
        eprintln!("no usable Hermes Desktop session cookies found for {url}");
        std::process::exit(1);
    };
    println!(
        "imported Hermes Desktop session for {}",
        session.display_host()
    );
    let endpoint = Endpoint::RemoteSignIn {
        session: Arc::new(session),
    };
    let target = resolve_target(&endpoint).unwrap_or_else(|error| {
        eprintln!("ticket mint failed: {error}");
        std::process::exit(1);
    });
    println!("socket ticket ok: {}", redact_url(&target.url));
    let mut connection =
        GatewayClient::connect(target, ClientIdentity::default()).unwrap_or_else(|error| {
            eprintln!("gateway connect failed: {error}");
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
        eprintln!("projects.tree result invalid: {error}");
        std::process::exit(1);
    });
    let rows = flatten_project_sessions(&tree, 10);
    println!("connected read-only; {} session(s) visible", rows.len());
    connection.join();
}
