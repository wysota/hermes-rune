//! Headless remote sign-in check (read-only after login; no prompts are sent).
//!
//! Credentials come from environment variables, never argv:
//!   HERMES_REMOTE_URL=http://host:9120
//!   HERMES_REMOTE_USERNAME=alice
//!   HERMES_REMOTE_PASSWORD=...
//!   cargo run -q -p hermes-protocol --example remote_sign_in
//!
//! Override the env variable names with `--username-env VAR` / `--password-env VAR`.

use hermes_protocol::{
    ClientIdentity, GatewayClient, ProjectsTreeResult, flatten_project_sessions, probe_remote_auth,
    redact_url, resolve_target, sign_in_remote_with_provider,
};
use serde_json::json;
use std::sync::Arc;

fn main() {
    let mut url = std::env::var("HERMES_REMOTE_URL").ok();
    let mut username_env = "HERMES_REMOTE_USERNAME".to_owned();
    let mut password_env = "HERMES_REMOTE_PASSWORD".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--username-env" => {
                username_env = args
                    .next()
                    .unwrap_or_else(|| fail("--username-env needs a variable name"));
            }
            "--password-env" => {
                password_env = args
                    .next()
                    .unwrap_or_else(|| fail("--password-env needs a variable name"));
            }
            other => fail(&format!("unknown argument {other}")),
        }
    }
    let url = url.unwrap_or_else(|| fail("set HERMES_REMOTE_URL or pass --url"));
    let username = std::env::var(&username_env)
        .unwrap_or_else(|_| fail(&format!("environment variable {username_env} is not set")));
    let password = std::env::var(&password_env)
        .unwrap_or_else(|_| fail(&format!("environment variable {password_env} is not set")));

    let info = probe_remote_auth(&url).unwrap_or_else(|error| fail(&format!("probe: {error}")));
    println!(
        "remote {}: auth_required={} providers={}",
        info.display_host,
        info.auth_required,
        info.provider_names()
    );
    if !info.auth_required {
        fail("this remote does not require sign-in; use the probe example instead");
    }
    let provider = info
        .password_provider()
        .map(|provider| provider.name.clone())
        .unwrap_or_else(|| {
            fail(&format!(
                "no password provider advertised ({}); browser sign-in is not supported by this example",
                info.provider_names()
            ))
        });

    let session = sign_in_remote_with_provider(&url, &provider, &username, &password)
        .unwrap_or_else(|error| fail(&format!("sign-in failed: {error}")));
    let session = Arc::new(session);
    println!("sign-in succeeded; minting a gateway socket ticket");

    // Exercises the same path the app uses for a signed-in remote.
    let endpoint = hermes_protocol::Endpoint::RemoteSignIn {
        session: session.clone(),
    };
    let target =
        resolve_target(&endpoint).unwrap_or_else(|error| fail(&format!("ticket: {error}")));
    println!("dial target: {}", redact_url(&target.url));

    let mut connection = GatewayClient::connect(target, ClientIdentity::default())
        .unwrap_or_else(|error| fail(&format!("connect: {error}")));
    let _notices = connection.take_notices();
    let value = connection
        .client
        .request("projects.tree", json!({}))
        .unwrap_or_else(|error| fail(&format!("projects.tree: {error}")));
    let tree: ProjectsTreeResult = serde_json::from_value(value)
        .unwrap_or_else(|error| fail(&format!("projects.tree result: {error}")));
    let rows = flatten_project_sessions(&tree, 10);
    println!("connected: {} session(s) visible", rows.len());
    for row in rows.iter().take(5) {
        println!(
            "- {} [{}]",
            row.display_title(),
            if row.source.is_empty() {
                "unknown"
            } else {
                &row.source
            }
        );
    }
    connection.join();
}

fn fail(message: &str) -> ! {
    eprintln!("remote_sign_in: {message}");
    std::process::exit(1);
}
