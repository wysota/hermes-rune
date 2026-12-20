//! Live media-fetch diagnostic: reads one gateway-host file through the same authenticated
//! `/api/fs/read-data-url` path the client uses for inline images. Prints only byte counts and
//! magic header, never file contents or secrets.

use std::sync::Arc;

use hermes_protocol::requests::fresh_id;
use hermes_protocol::{
    ClientIdentity, Endpoint, GatewayClient, SessionCreateResult, import_hermes_session,
    read_gateway_media, resolve_target,
};

fn main() {
    let mut url = None;
    let mut path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--path" => path = args.next(),
            other => fail(&format!("unknown argument {other}")),
        }
    }
    let url = url.unwrap_or_else(|| fail("--url is required"));
    let path = path.unwrap_or_else(|| fail("--path is required"));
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

    let value = client
        .request(
            "session.create",
            hermes_protocol::requests::create_session_params(&fresh_id("media-probe")),
        )
        .unwrap_or_else(|error| fail(&format!("session.create: {error}")));
    let created: SessionCreateResult = serde_json::from_value(value)
        .unwrap_or_else(|error| fail(&format!("create parse: {error}")));

    match read_gateway_media(&endpoint, &path, Some(&created.session_id)) {
        Ok(bytes) => {
            let magic = &bytes[..bytes.len().min(12)];
            println!(
                "media fetch ok: {} bytes, magic={:02x?}",
                bytes.len(),
                magic
            );
        }
        Err(error) => println!("media fetch failed: {error}"),
    }
    connection.join();
}

fn fail(message: &str) -> ! {
    eprintln!("media_probe: {message}");
    std::process::exit(1);
}
