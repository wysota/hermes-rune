//! Live attachment staging diagnostic: creates an unprompted hidden session, uploads a small
//! image with `image.attach_bytes` and a small file with `file.attach` (both by value, so the
//! remote gateway needs no matching local path), prints receipts, and sends no prompt.

use std::sync::Arc;

use hermes_protocol::requests::{
    create_session_params, file_attach_data_url_params, fresh_id, image_attach_bytes_params,
};
use hermes_protocol::{
    AttachedImageResult, ClientIdentity, Endpoint, FileAttachResult, GatewayClient,
    SessionCreateResult, base64_data_url, encode_base64, import_hermes_session, resolve_target,
};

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
    let endpoint = Endpoint::RemoteSignIn {
        session: Arc::new(session),
    };
    let target =
        resolve_target(&endpoint).unwrap_or_else(|error| fail(&format!("ticket: {error}")));
    let mut connection = GatewayClient::connect(target, ClientIdentity::default())
        .unwrap_or_else(|error| fail(&format!("connect: {error}")));
    let _notices = connection.take_notices();
    let client = connection.client.clone();
    let created_value = client
        .request(
            "session.create",
            create_session_params(&fresh_id("attach-probe")),
        )
        .unwrap_or_else(|error| fail(&format!("session.create: {error}")));
    let created: SessionCreateResult = serde_json::from_value(created_value)
        .unwrap_or_else(|error| fail(&format!("create parse: {error}")));
    let sid = created.session_id;

    let png: &[u8] = include_bytes!("../../../fixtures/demo-cat.png");
    let value = client
        .request(
            "image.attach_bytes",
            image_attach_bytes_params(&sid, &encode_base64(png), "probe.png"),
        )
        .unwrap_or_else(|error| fail(&format!("image.attach_bytes: {error}")));
    let image: AttachedImageResult = serde_json::from_value(value)
        .unwrap_or_else(|error| fail(&format!("image parse: {error}")));
    println!(
        "image.attach_bytes: attached={} name={:?} count={:?}",
        image.attached, image.name, image.count
    );

    let text = b"attachment probe\n";
    let value = client
        .request(
            "file.attach",
            file_attach_data_url_params(&sid, "probe.txt", &base64_data_url("text/plain", text)),
        )
        .unwrap_or_else(|error| fail(&format!("file.attach: {error}")));
    let file: FileAttachResult =
        serde_json::from_value(value).unwrap_or_else(|error| fail(&format!("file parse: {error}")));
    println!(
        "file.attach: attached={} name={:?} refText={:?}",
        file.attached, file.name, file.ref_text
    );
    connection.join();
}

fn fail(message: &str) -> ! {
    eprintln!("attachment_probe: {message}");
    std::process::exit(1);
}
