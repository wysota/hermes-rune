//! Safety helpers for untrusted gateway/group content.
//!
//! Room messages can come from another computer. Links may only open explicit public `http(s)`
//! destinations after a user click, local/app targets and rich fences stay inert source, and
//! diagnostic strings never echo credentials, cookies, tokens, peer grants or credential URLs.

use std::net::{Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupLinkBlockReason {
    UnsupportedScheme,
    LocalTarget,
    Credentials,
    InlineImage,
    LocalHost,
    PrivateAddress,
    Invalid,
}

impl GroupLinkBlockReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::UnsupportedScheme => {
                "Only public http:// and https:// links open from group chats."
            }
            Self::LocalTarget => "Local file and app links stay inactive in group chats.",
            Self::Credentials => "Links containing credentials are blocked in group chats.",
            Self::InlineImage => "Images in group messages are not loaded.",
            Self::LocalHost => "Localhost and .local addresses are blocked in group chats.",
            Self::PrivateAddress => {
                "Private, loopback, link-local and mapped network addresses are blocked in group chats."
            }
            Self::Invalid => "That link is not a valid public http(s) address.",
        }
    }
}

fn private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || (a == 100 && (64..=127).contains(&b))
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn private_ipv6(ip: Ipv6Addr) -> bool {
    // Any IPv4-mapped/compatible form is blocked as a mapped address even if its embedded IPv4
    // looks public; browsers have historically treated these unexpectedly.
    if ip.to_ipv4_mapped().is_some() || ip.to_ipv4().is_some() {
        return true;
    }
    let segments = ip.segments();
    // Allow only global unicast 2000::/3, excluding documentation and benchmarking prefixes.
    if segments[0] & 0xe000 != 0x2000 {
        return true;
    }
    let documentation = segments[0] == 0x2001 && segments[1] == 0x0db8;
    let benchmarking = segments[0] == 0x2001 && segments[1] == 0x0002 && segments[2] == 0;
    documentation || benchmarking
}

fn looks_numeric_host(domain: &str) -> bool {
    if domain.is_empty() || !domain.contains('.') {
        return true;
    }
    let last = domain.rsplit('.').next().unwrap_or("");
    last.is_empty() || last.chars().all(|ch| ch.is_ascii_digit()) || last.starts_with("0x")
}

/// Classify one link target for safe group rendering. Only explicit public `http://`/`https://`
/// URLs without credentials resolve; everything else is an inactive text span with a reason.
pub fn classify_group_link(raw: &str) -> Result<String, GroupLinkBlockReason> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(GroupLinkBlockReason::Invalid);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("file:")
        || lower.starts_with("~/")
        || (lower.starts_with('/') && !lower.starts_with("//"))
        || lower.starts_with('#')
        || lower.starts_with("mailto:")
        || (trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'/' | b'\\'))
    {
        return Err(GroupLinkBlockReason::LocalTarget);
    }
    if lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("vbscript:")
    {
        return Err(GroupLinkBlockReason::UnsupportedScheme);
    }
    let parsed = Url::parse(trimmed).map_err(|_| GroupLinkBlockReason::Invalid)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(GroupLinkBlockReason::UnsupportedScheme);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(GroupLinkBlockReason::Credentials);
    }
    if parsed.query_pairs().any(|(key, _)| {
        let key = key.to_ascii_lowercase();
        [
            "token",
            "secret",
            "password",
            "passwd",
            "api_key",
            "apikey",
            "access_key",
            "auth",
            "credential",
            "cookie",
            "session",
            "signature",
            "grant",
        ]
        .iter()
        .any(|needle| key.contains(needle))
    }) {
        return Err(GroupLinkBlockReason::Credentials);
    }
    let Some(host) = parsed.host() else {
        return Err(GroupLinkBlockReason::Invalid);
    };
    match host {
        Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            if domain == "localhost"
                || domain.ends_with(".localhost")
                || domain == "local"
                || domain.ends_with(".local")
            {
                return Err(GroupLinkBlockReason::LocalHost);
            }
            if domain.is_empty() || looks_numeric_host(&domain) {
                return Err(GroupLinkBlockReason::Invalid);
            }
        }
        Host::Ipv4(ip) => {
            if private_ipv4(ip) {
                return Err(GroupLinkBlockReason::PrivateAddress);
            }
        }
        Host::Ipv6(ip) => {
            if private_ipv6(ip) {
                return Err(GroupLinkBlockReason::PrivateAddress);
            }
        }
    }
    Ok(parsed.to_string())
}

/// Rich fences that commonly render diagrams/graphics or active content are always shown as
/// inert source in group messages.
pub fn rich_group_fence(lang: &str) -> bool {
    matches!(
        lang.trim().to_ascii_lowercase().as_str(),
        "listing" | "mermaid" | "svg" | "html" | "xml" | "math"
    )
}

fn starts_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn boundary_before(text: &str, index: usize) -> bool {
    text[..index]
        .chars()
        .next_back()
        .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_')
}

fn redact_url_token(token: &str) -> String {
    match Url::parse(token) {
        Ok(mut url) => {
            let sensitive = !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some();
            if !sensitive {
                return token.to_owned();
            }
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => {
            if token.contains('@') || token.contains('?') || token.contains('#') {
                "<redacted-url>".to_owned()
            } else {
                token.to_owned()
            }
        }
    }
}

fn sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "authorization",
        "cookie",
        "token",
        "secret",
        "password",
        "passwd",
        "passphrase",
        "api_key",
        "apikey",
        "credential",
        "grant",
        "bearer",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Remove credentials/secret values from gateway diagnostic text before displaying it. This is
/// intentionally conservative: over-redaction is acceptable, leaked secrets are not.
pub fn redact_group_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut index = 0usize;
    while index < raw.len() {
        let rest = &raw[index..];
        if starts_ignore_ascii_case(rest, "http://") || starts_ignore_ascii_case(rest, "https://") {
            let mut end = index;
            for (offset, ch) in rest.char_indices() {
                if offset == 0 {
                    continue;
                }
                if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>') {
                    break;
                }
                end = index + offset + ch.len_utf8();
            }
            if end == index {
                end = index + rest.chars().next().map(char::len_utf8).unwrap_or(0);
            }
            out.push_str(&redact_url_token(&raw[index..end]));
            index = end;
            continue;
        }
        if boundary_before(raw, index)
            && (starts_ignore_ascii_case(rest, "bearer ")
                || starts_ignore_ascii_case(rest, "basic "))
        {
            let scheme_len = 6;
            let scheme_end = index + scheme_len;
            out.push_str(&raw[index..scheme_end]);
            let mut cursor = scheme_end;
            while raw[cursor..]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
            {
                let ch = raw[cursor..].chars().next().unwrap();
                out.push(ch);
                cursor += ch.len_utf8();
            }
            while cursor < raw.len() {
                let ch = raw[cursor..].chars().next().unwrap();
                if ch.is_whitespace() || matches!(ch, ',' | ';' | '"' | '\'') {
                    break;
                }
                cursor += ch.len_utf8();
            }
            if cursor > scheme_end {
                out.push_str("••••");
                index = cursor;
            } else {
                index = scheme_end;
            }
            continue;
        }
        if boundary_before(raw, index) {
            let mut key_end = index;
            for (offset, ch) in rest.char_indices() {
                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                    key_end = index + offset + ch.len_utf8();
                } else {
                    break;
                }
            }
            if key_end > index {
                let key = &raw[index..key_end];
                let mut cursor = key_end;
                if matches!(raw[cursor..].chars().next(), Some('"' | '\'')) {
                    cursor += raw[cursor..].chars().next().unwrap().len_utf8();
                }
                while let Some(ch) = raw[cursor..].chars().next() {
                    if ch.is_whitespace() {
                        cursor += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                if matches!(raw[cursor..].chars().next(), Some(':' | '=')) && sensitive_key(key) {
                    cursor += 1;
                    while let Some(ch) = raw[cursor..].chars().next() {
                        if ch.is_whitespace() {
                            cursor += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    out.push_str(&raw[index..cursor]);
                    if matches!(raw[cursor..].chars().next(), Some('"' | '\'')) {
                        let quote = raw[cursor..].chars().next().unwrap();
                        out.push(quote);
                        out.push_str("••••");
                        out.push(quote);
                        cursor += quote.len_utf8();
                        while let Some(ch) = raw[cursor..].chars().next() {
                            let next = cursor + ch.len_utf8();
                            if ch == quote {
                                cursor = next;
                                break;
                            }
                            cursor = next;
                        }
                    } else if starts_ignore_ascii_case(&raw[cursor..], "bearer ")
                        || starts_ignore_ascii_case(&raw[cursor..], "basic ")
                    {
                        let scheme: String = raw[cursor..].chars().take(6).collect();
                        out.push_str(&scheme);
                        cursor += scheme.len();
                        while raw[cursor..]
                            .chars()
                            .next()
                            .is_some_and(char::is_whitespace)
                        {
                            let ch = raw[cursor..].chars().next().unwrap();
                            out.push(ch);
                            cursor += ch.len_utf8();
                        }
                        while cursor < raw.len() {
                            let ch = raw[cursor..].chars().next().unwrap();
                            if ch.is_whitespace() || matches!(ch, ',' | ';' | '"' | '\'') {
                                break;
                            }
                            cursor += ch.len_utf8();
                        }
                        out.push_str("••••");
                    } else {
                        while cursor < raw.len() {
                            let ch = raw[cursor..].chars().next().unwrap();
                            if ch.is_whitespace() || matches!(ch, ',' | ';' | '\n' | '\r') {
                                break;
                            }
                            cursor += ch.len_utf8();
                        }
                        out.push_str("••••");
                    }
                    index = cursor;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// Byte ranges of plain `@handle` mentions in text. Emails and addresses already covered by the
/// Markdown parser's mention ranges are excluded; the caller highlights these without creating
/// links or auto-addressing.
pub fn group_handle_ranges(text: &str, existing: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] != b'@' {
            index += text[index..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
            continue;
        }
        let boundary = index == 0
            || text[..index].chars().next_back().is_none_or(|ch| {
                !ch.is_ascii_alphanumeric() && !matches!(ch, '.' | '_' | '%' | '+' | '-')
            });
        let mut end = index + 1;
        while end < text.len() {
            let ch = text[end..].chars().next().unwrap();
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                end += ch.len_utf8();
            } else {
                break;
            }
        }
        if boundary
            && end > index + 1
            && !existing
                .iter()
                .any(|(start, stop)| *start < end && *stop > index)
        {
            out.push((index, end));
            index = end;
            continue;
        }
        index += 1;
    }
    out
}

#[cfg(test)]
mod group_content_safety {
    use super::*;

    #[test]
    fn public_and_private_link_classification() {
        assert!(classify_group_link("https://example.com/docs?q=1").is_ok());
        assert!(classify_group_link("http://93.184.216.34/path").is_ok());
        assert!(classify_group_link("https://[2606:2800:220:1:248:1893:25c8:1946]/").is_ok());
        for blocked in [
            "http://localhost/",
            "http://bot.localhost/",
            "http://printer.local/",
            "http://2130706433/",
            "http://0x7f000001/",
            "http://127.0.0.1/",
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/",
            "http://0.0.0.0/",
            "http://100.64.0.1/",
            "http://[::1]/",
            "http://[fc00::1]/",
            "http://[fd12:3456::1]/",
            "http://[fe80::1]/",
            "http://[ff02::1]/",
            "http://[2001:db8::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:93.184.216.34]/",
            "http://user:pass@example.com/",
            "http://user@example.com/",
            "https://example.com/?token=abc#frag",
            "file:///etc/passwd",
            "/etc/passwd",
            "~/secret.txt",
            "C:\\Users\\secret.txt",
            "mailto:someone@example.com",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "https://example.com with space",
        ] {
            let result = classify_group_link(blocked);
            assert!(result.is_err(), "should block {blocked}: {result:?}");
        }
        assert_eq!(
            classify_group_link("javascript:alert(1)"),
            Err(GroupLinkBlockReason::UnsupportedScheme)
        );
        assert_eq!(
            classify_group_link("http://user:pass@example.com/"),
            Err(GroupLinkBlockReason::Credentials)
        );
        assert_eq!(
            classify_group_link("http://127.0.0.1/"),
            Err(GroupLinkBlockReason::PrivateAddress)
        );
        assert_eq!(
            classify_group_link("http://localhost/"),
            Err(GroupLinkBlockReason::LocalHost)
        );
        assert!(rich_group_fence("mermaid"));
        assert!(rich_group_fence("SVG"));
        assert!(rich_group_fence("listing"));
        assert!(!rich_group_fence("rust"));
    }

    #[test]
    fn diagnostic_text_redacts_secrets_urls_cookies_headers_and_grants() {
        let raw = "failed Authorization: Bearer sk-live-123token; Cookie: sid=abc123; \
token=plain-secret api_key=\"key-value\" password=hunter2 grant=peer-grant-9 \
https://user:pass@example.com/path?access_token=url-token#frag \
Bearer another-secret";
        let redacted = redact_group_text(raw);
        for secret in [
            "sk-live-123token",
            "abc123",
            "plain-secret",
            "key-value",
            "hunter2",
            "peer-grant-9",
            "user:pass",
            "access_token",
            "url-token",
            "frag",
            "another-secret",
        ] {
            assert!(!redacted.contains(secret), "leaked {secret}: {redacted}");
        }
        assert!(redacted.contains("failed"), "{redacted}");
        assert!(redact_group_text("ordinary diagnostics stay readable").contains("readable"));
        assert!(
            redact_group_text("{\"token\":\"json-secret\"}")
                .find("json-secret")
                .is_none()
        );
    }

    #[test]
    fn handle_ranges_skip_emails_and_existing_mentions() {
        let text = "Ask @reviewer and a@example.com but not @file:src or @scribe";
        let file_start = text.find("@file").unwrap();
        let ranges = group_handle_ranges(text, &[(file_start, file_start + 5)]);
        let labels = ranges
            .iter()
            .map(|(start, end)| &text[*start..*end])
            .collect::<Vec<_>>();
        assert_eq!(labels, vec!["@reviewer", "@scribe"]);
    }
}
