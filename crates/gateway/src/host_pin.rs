//! The Host wall — the DNS-rebinding refusal at the front of the router.
//!
//! A browser only dials this gateway with an attacker-chosen name when a
//! page it loaded re-bound that name to this machine's address (DNS
//! rebinding); the request then carries the attacker's name as `Host`, and
//! the browser attaches whatever ambient credentials apply — the paired
//! phone UI's token lives in `localStorage` on this very origin. Refusing
//! every `Host` that is not a loopback name, an IP literal, or an operator
//! allowlisted hostname closes that path without touching any real client:
//! local clients dial loopback names, and the pairing QR dials IP literals.
//!
//! Loopback names and IP literals are always accepted because they cannot be
//! re-bound: the attacker would have to already own the name for the browser
//! to send it. A request with no `Host` at all is not the rebinding shape
//! (no browser sends one) and passes; a present-but-foreign name is refused
//! before auth with the lever named, and the same test is applied to
//! `Origin` whenever a client sends that header.

use crate::TransportState;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;

/// The Host values this gateway accepts, beyond the always-allowed set.
/// Exact and case-insensitive after trimming — no wildcards, no suffix
/// matches, because a suffix match (`*.example.com`) is exactly the shape a
/// rebinding subdomain would wear.
pub(crate) fn host_allowed(host_header: &str, allowed_hosts: &[String]) -> bool {
    let Some(name) = strip_port(host_header) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    if name == "localhost" {
        return true;
    }
    // Any IP literal — loopback, LAN, tailnet. The pairing QR hands out
    // `http://<ip>:<port>`, and an IP literal is not a name a malicious DNS
    // answer can re-bind. A link-local literal may carry a zone suffix
    // (`fe80::1%en0`); the zone scopes the interface, not the host, so it is
    // stripped before the parse.
    let zone_free = name.split('%').next().unwrap_or(&name);
    if zone_free.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    allowed_hosts
        .iter()
        .any(|allowed| allowed.trim().to_ascii_lowercase() == name)
}

/// The `Origin` test: same wall as `Host`, applied when a browser-shaped
/// client declares where the request came from. `Origin: null` (sandboxed
/// frames, some redirects) and non-http schemes carry no dialable host and
/// are refused by default.
pub(crate) fn origin_allowed(origin: &str, allowed_hosts: &[String]) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && host_allowed(authority, allowed_hosts)
}

/// Split `host[:port]` (and `[v6]:port`) into the name, refusing shapes that
/// do not parse cleanly. An unbracketed IPv6 literal with a port is
/// ambiguous and is refused rather than guessed at; well-formed clients
/// bracket it.
fn strip_port(host_header: &str) -> Option<&str> {
    let host = host_header.trim();
    // A bare IP literal (an unbracketed `::1`) is its own name — parse it
    // before the port split, whose colon rules would misread it.
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Some(host);
    }
    if let Some(rest) = host.strip_prefix('[') {
        let end = rest.find(']')?;
        let name = &rest[..end];
        let tail = &rest[end + 1..];
        let port_ok = tail.is_empty()
            || (tail.starts_with(':')
                && !tail[1..].is_empty()
                && tail[1..].bytes().all(|b| b.is_ascii_digit()));
        return port_ok.then_some(name);
    }
    match host.split_once(':') {
        None => Some(host),
        Some((name, port))
            if name.find(':').is_none()
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Some(name)
        }
        _ => None,
    }
}

pub(crate) const CANVAS_ARTIFACT_PATH_ROUTE: &str =
    "/api/v1/canvas/artifacts/:session_id/:tab_id/:token/*path";

/// Only the read-only artifact route can handle an opaque origin. The handler
/// then requires a cell ticket and checks the actual served MIME type.
fn is_opaque_canvas_read(request: &Request, origin: Option<&str>) -> bool {
    origin == Some("null")
        && request.headers().get_all(header::ORIGIN).iter().count() == 1
        && request.method() == Method::GET
        && request
            .extensions()
            .get::<MatchedPath>()
            .is_some_and(|path| path.as_str() == CANVAS_ARTIFACT_PATH_ROUTE)
}

/// Refuse the request when its `Host` — or its `Origin`, when present —
/// names something no real client of this gateway would dial.
pub(crate) async fn pin_host(
    State(state): State<TransportState>,
    request: Request,
    next: Next,
) -> Response {
    // Arc-read off the live generation: a config replace takes effect
    // without a restart, and the per-request cost is one Arc bump.
    let allowed_hosts = state
        .runtime
        .generation()
        .config
        .gateway
        .allowed_hosts
        .clone();
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let host_bad = host
        .map(|host| !host_allowed(host, &allowed_hosts))
        .unwrap_or(false);
    let origin_bad = origin
        .map(|origin| !origin_allowed(origin, &allowed_hosts))
        .unwrap_or(false)
        && !is_opaque_canvas_read(&request, origin);
    if !host_bad && !origin_bad {
        return next.run(request).await;
    }

    // Name the check that failed — a log line blaming the Host when the
    // Origin was the offender sends the operator editing the wrong key.
    let (header_name, header_value) = if origin_bad {
        ("Origin", origin.unwrap_or_default())
    } else {
        ("Host", host.unwrap_or_default())
    };
    tracing::warn!(
        host = %header_value,
        "request refused: {header_name} not on the gateway allowlist"
    );
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({
            "error": format!(
                "{header_name} '{header_value}' is not allowed. Dial the gateway \
                 by a loopback name or an IP literal, or add the hostname to \
                 [gateway] allowed_hosts in config.toml."
            )
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::{host_allowed, origin_allowed};

    fn allowed(hosts: &[&str]) -> Vec<String> {
        hosts.iter().map(|h| h.to_string()).collect()
    }

    #[test]
    fn loopback_names_and_ip_literals_are_always_accepted() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.0.0.1:18789",
            "localhost:5000",
            "[::1]",
            "[::1]:18789",
            "::1",
            "192.168.1.24:18789",
            "100.64.0.7",
            "[fe80::1%25en0]:5000",
        ] {
            assert!(host_allowed(host, &[]), "{host} must be accepted");
        }
    }

    #[test]
    fn a_foreign_name_is_refused_even_from_the_empty_allowlist() {
        for host in [
            "evil.example",
            "evil.example:443",
            "attacker.oxagent.dev",
            "localhost.evil.example",
            "127.0.0.1.evil.example",
        ] {
            assert!(!host_allowed(host, &[]), "{host} must be refused");
        }
    }

    #[test]
    fn an_allowlisted_name_is_accepted_exactly_and_case_insensitively() {
        let hosts = allowed(&["MacBook-Pro.local", "box.tail1234.ts.net"]);
        assert!(host_allowed("macbook-pro.local:18789", &hosts));
        assert!(host_allowed("  BOX.TAIL1234.TS.NET  ", &hosts));
        // A rebinding shape that merely CONTAINS an allowed name is refused.
        assert!(!host_allowed("box.tail1234.ts.net.evil.example", &hosts));
        assert!(!host_allowed("not-in-list.example", &hosts));
    }

    #[test]
    fn malformed_host_headers_are_refused() {
        for host in ["", "   ", "[::1", "[::1]:", "127.0.0.1:abc", "a:b:c"] {
            assert!(!host_allowed(host, &[]), "{host:?} must be refused");
        }
    }

    #[test]
    fn origins_follow_the_same_wall() {
        let hosts = allowed(&["box.local"]);
        assert!(origin_allowed("http://127.0.0.1:18789", &[]));
        assert!(origin_allowed("https://localhost", &[]));
        assert!(origin_allowed("http://box.local", &hosts));
        assert!(!origin_allowed("http://evil.example", &[]));
        assert!(!origin_allowed("http://box.local.evil.example", &hosts));
        // `null` (sandboxed frames) and exotic schemes carry no dialable host.
        assert!(!origin_allowed("null", &[]));
        assert!(!origin_allowed("file://", &[]));
        assert!(!origin_allowed("http://", &[]));
    }
}
