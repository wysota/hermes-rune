//! Live local REST diagnostic: resolves the local gateway attach target, mints a one-request
//! same-user native HTTP ticket on the private control socket, and reads the authoritative
//! paginated `/api/sessions` list. Prints counts/ids only and never prints the ticket.

use hermes_protocol::{Endpoint, list_local_gateway_sessions, resolve_target};

fn main() {
    let target = resolve_target(&Endpoint::LocalAttach { hermes_bin: None })
        .unwrap_or_else(|error| fail(&format!("attach: {error}")));
    let Some(access) = target.local_http.clone() else {
        fail("attach target did not report the local HTTP access metadata");
    };
    println!(
        "local api origin: {} (profile home present={}, control home present={})",
        access.api_origin,
        !access.profile_id.trim().is_empty(),
        access.control_home.is_some()
    );
    let page = list_local_gateway_sessions(&access, None, 5, 0)
        .unwrap_or_else(|error| fail(&format!("local REST session list: {error}")));
    println!(
        "local REST sessions: total={} returned={}",
        page.total,
        page.sessions.len()
    );
    for row in page.sessions.iter().take(5) {
        println!("- {} ({} messages)", row.display_title(), row.message_count);
    }
}

fn fail(message: &str) -> ! {
    eprintln!("local_sessions_probe: {message}");
    std::process::exit(1);
}
