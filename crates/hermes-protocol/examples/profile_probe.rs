//! Live multi-profile diagnostic: lists gateway profiles and per-profile session counts from the
//! authoritative REST list (`?profile=`), and shows whether profile-scoped `model.options`
//! answers. Prints names/counts only, no secrets.

use std::sync::Arc;

use hermes_protocol::requests::model_options_params;
use hermes_protocol::{
    ClientIdentity, Endpoint, GatewayClient, ModelOptionsResult, import_hermes_session,
    resolve_target,
};
use serde_json::{Value, json};

fn main() {
    let mut url = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            other => fail(&format!("unknown argument {other}")),
        }
    }
    let url = url.unwrap_or_else(|| fail("--url is required"));
    let Some(session) = import_hermes_session(&url) else {
        fail("no readable Hermes Desktop session cookies for this host");
    };
    let session = Arc::new(session);
    let endpoint = Endpoint::RemoteSignIn {
        session: session.clone(),
    };
    let target =
        resolve_target(&endpoint).unwrap_or_else(|error| fail(&format!("ticket: {error}")));
    let mut connection = GatewayClient::connect(target, ClientIdentity::default())
        .unwrap_or_else(|error| fail(&format!("connect: {error}")));
    let _notices = connection.take_notices();
    let client = connection.client.clone();

    let profiles = client
        .request("profiles.list", json!({"include_sessions": false}))
        .unwrap_or_else(|error| fail(&format!("profiles.list: {error}")));
    let rows = profiles
        .get("profiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    println!("profiles: {}", rows.len());
    for row in &rows {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let display = row
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let default = row
            .get("is_default")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        println!("  name={name} display={display} default={default}");
        client.set_profile(Some(name));
        match session.list_sessions_for_profile(5, 0, Some(name)) {
            Ok(page) => println!(
                "    REST session list: {} rows (total {})",
                page.sessions.len(),
                page.total
            ),
            Err(error) => println!("    REST session list failed: {error}"),
        }
        match client.request("model.options", model_options_params(None, false)) {
            Ok(value) => match serde_json::from_value::<ModelOptionsResult>(value) {
                Ok(options) => println!(
                    "    model.options: provider={} model={} providers={}",
                    options.provider,
                    options.model,
                    options.providers.len()
                ),
                Err(error) => println!("    model.options parse failed: {error}"),
            },
            Err(error) => println!("    model.options failed: {error}"),
        }
    }
    connection.join();
}

fn fail(message: &str) -> ! {
    eprintln!("profile_probe: {message}");
    std::process::exit(1);
}
