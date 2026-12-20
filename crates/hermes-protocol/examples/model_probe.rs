//! Live model-catalog / model-switch diagnostic for a remote signed in through Hermes Desktop
//! (or any gateway with a readable sign-in). Switches the model of a hidden, unprompted session
//! (no model call, no cost) and prints the receipt. Never prints secrets.
//!
//! `cargo run -q -p hermes-protocol --example model_probe -- --url http://192.168.1.146:9119`
//! Optional: `--provider anthropic --model claude-sonnet-4.5`.

use std::sync::Arc;

use hermes_protocol::requests::{
    create_session_params, fresh_id, model_mutate_params, model_options_params,
};
use hermes_protocol::{
    ClientIdentity, Endpoint, GatewayClient, ModelMutationReceipt, ModelOptionsResult,
    SessionCreateResult, import_hermes_session, resolve_target,
};

fn main() {
    let mut url = None;
    let mut wanted_provider = None;
    let mut wanted_model = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--provider" => wanted_provider = args.next(),
            "--model" => wanted_model = args.next(),
            other => fail(&format!("unknown argument {other}")),
        }
    }
    let url = url.unwrap_or_else(|| fail("--url is required"));
    let Some(session) = import_hermes_session(&url) else {
        fail("no readable Hermes Desktop session cookies for this host");
    };
    let endpoint = Endpoint::RemoteSignIn {
        session: Arc::new(session),
    };
    let target =
        resolve_target(&endpoint).unwrap_or_else(|error| fail(&format!("ticket: {error}")));
    let mut connection = GatewayClient::connect(target, ClientIdentity::default())
        .unwrap_or_else(|error| fail(&format!("connect: {error}")));
    let _notices = connection.take_notices();
    let client = connection.client.clone();

    let options: ModelOptionsResult = request_json(
        &client,
        "model.options",
        model_options_params(None, false),
        "model.options",
    );
    println!(
        "global default: provider={} model={} providers={}",
        options.provider,
        options.model,
        options.providers.len()
    );
    for provider in &options.providers {
        println!(
            "  {} ({}) models={} auth={:?} warning={:?}",
            provider.slug,
            provider.name,
            provider.models.len(),
            provider.authenticated,
            provider.warning
        );
    }

    let (provider, model) = match (wanted_provider, wanted_model) {
        (Some(provider), Some(model)) => (provider, model),
        _ => options
            .providers
            .iter()
            .find(|provider| provider.slug != options.provider && !provider.models.is_empty())
            .or_else(|| options.providers.iter().find(|p| !p.models.is_empty()))
            .map(|provider| (provider.slug.clone(), provider.models[0].clone()))
            .unwrap_or_else(|| fail("no selectable provider/model in the catalog")),
    };
    println!("will switch the unprompted hidden session to: provider={provider} model={model}");

    let created: SessionCreateResult = request_json(
        &client,
        "session.create",
        create_session_params(&fresh_id("model-probe")),
        "session.create",
    );
    let revision = created
        .revision
        .unwrap_or_else(|| fail("session.create returned no revision"));
    let generation = created
        .execution_generation
        .unwrap_or_else(|| fail("session.create returned no execution_generation"));
    println!(
        "created hidden session revision={revision} generation={generation} (not prompted; no stored row)"
    );

    let params = model_mutate_params(
        &created.session_id,
        revision,
        generation,
        &provider,
        &model,
        &fresh_id("model"),
    );
    match client.request("session.mutate", params) {
        Ok(value) => {
            let receipt: ModelMutationReceipt =
                serde_json::from_value(value.clone()).unwrap_or_default();
            println!(
                "session.mutate receipt: status={:?} revision={:?} generation={:?} confirm_required={} raw_keys={:?}",
                receipt.status,
                receipt.revision,
                receipt.execution_generation,
                receipt.confirm_required
                    || receipt.status.as_deref() == Some("confirmation_required"),
                value
                    .as_object()
                    .map(|object| object.keys().cloned().collect::<Vec<_>>())
            );
            if let Some(message) = receipt.confirm_message {
                println!("confirmation message: {message}");
            }
        }
        Err(error) => println!("session.mutate failed: {error}"),
    }

    if let Ok(value) = client.request(
        "model.options",
        model_options_params(Some(&created.session_id), false),
    ) && let Ok(scoped) = serde_json::from_value::<ModelOptionsResult>(value)
    {
        println!(
            "session context now reports: provider={} model={}",
            scoped.provider, scoped.model
        );
    }
    connection.join();
}

fn request_json<T: serde::de::DeserializeOwned>(
    client: &GatewayClient,
    method: &str,
    params: serde_json::Value,
    what: &str,
) -> T {
    let value = client
        .request(method, params)
        .unwrap_or_else(|error| fail(&format!("{what}: {error}")));
    serde_json::from_value(value).unwrap_or_else(|error| fail(&format!("{what} result: {error}")))
}

fn fail(message: &str) -> ! {
    eprintln!("model_probe: {message}");
    std::process::exit(1);
}
