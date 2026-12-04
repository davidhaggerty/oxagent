//! The REST proxy to the bundled gateway: one shared pooled HTTP client
//! (keep-alive — no per-request TCP connect/teardown), the async command the
//! frontend calls for every REST hop, the per-route timeout matrix, and the
//! bounded body read.
//!
//! Compression is deliberately off for desktop traffic: the client never
//! sends `Accept-Encoding`, so the gateway's `CompressionLayer` answers
//! identity. On loopback the wire is effectively free while gzip costs CPU on
//! both ends (compress + decompress) plus the latency of the compression
//! round trip per hop — uncompressed is the measured-choice default, not an
//! accident.

use serde::Serialize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tauri::State;

use super::GatewayManager;

/// Proxied gateway requests currently in flight. The fd sampler reads this to
/// qualify the fd-slope warn: a sustained fd climb while zero requests are
/// proxied is the leak signature; during active traffic the churn is
/// legitimate.
static PROXIED_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn proxied_requests_in_flight() -> usize {
    PROXIED_IN_FLIGHT.load(Ordering::Relaxed)
}

/// The gateway response surfaced to JS: the HTTP status code (so callers can
/// distinguish e.g. 202 Accepted from 200 OK) plus the response body. The
/// previous contract returned only the body string and discarded the status,
/// losing the semantic distinction at the proxy boundary. See [P3] proxy status.
#[derive(Serialize)]
pub(crate) struct GatewayResponse {
    status: u16,
    body: String,
}

/// Bound on any single response body so a malformed or runaway gateway
/// response can't grow the buffer unbounded. 16 MiB is well above any JSON
/// payload this gateway produces; responses larger than that are almost
/// certainly a bug rather than legitimate data.
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

#[tauri::command]
pub(crate) async fn gateway_request(
    manager: State<'_, GatewayManager>,
    base_url: String,
    path: String,
    token: String,
    method: String,
    body: Option<String>,
) -> Result<GatewayResponse, String> {
    let manager = manager.inner().clone();
    gateway_request_async(&manager, base_url, path, token, method, body).await
}

pub(crate) async fn gateway_request_async(
    manager: &GatewayManager,
    base_url: String,
    path: String,
    token: String,
    method: String,
    body: Option<String>,
) -> Result<GatewayResponse, String> {
    // Guard so every return path (early error or body read) decrements exactly
    // once — the counter brackets the whole hop including the body read.
    struct InFlightGuard;
    impl Drop for InFlightGuard {
        fn drop(&mut self) {
            PROXIED_IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
        }
    }
    PROXIED_IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    let _in_flight = InFlightGuard;

    let (host, port) = manager.resolve_gateway_host(&base_url)?;
    // The availability check stays off the async workers: the fast path is a
    // pair of atomic loads, and the full supervision path (lock, PID file,
    // health probe, possible respawn) blocks.
    let check = manager.clone();
    let host_for_check = host.clone();
    tauri::async_runtime::spawn_blocking(move || check.ensure_available(&host_for_check, port))
        .await
        .map_err(|error| error.to_string())??;

    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let url = format!("http://{host}:{port}{path}");

    let method_upper = method.trim().to_ascii_uppercase();
    let timeout = request_timeout(&method_upper, &path);
    let method = reqwest::Method::from_bytes(method_upper.as_bytes())
        .map_err(|error| format!("Unsupported HTTP method: {error}"))?;

    let mut request = manager
        .http
        .request(method, &url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .timeout(timeout);
    if let Some(body) = body.filter(|body| !body.is_empty()) {
        request = request
            .header("Content-Type", "application/json")
            .body(body);
    }

    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            // A refused connection means the supervisor's readiness mark is
            // stale: drop it so the next request re-runs the full
            // availability path and respawns instead of failing repeatedly
            // against the fast path. Every other error (timeout, mid-request
            // reset) keeps the mark — the gateway is up, this request failed.
            if error.is_connect() {
                manager.note_gateway_unreachable();
            }
            return Err(error.to_string());
        }
    };

    let status = response.status().as_u16();
    let bytes = read_body_capped(response, MAX_RESPONSE_BYTES).await?;
    let body = String::from_utf8(bytes)
        .map_err(|error| format!("Gateway response was not valid UTF-8: {error}"))?;
    Ok(GatewayResponse { status, body })
}

/// Read the response body with a hard cap. A known `Content-Length`
/// preallocates the buffer — a multi-MB history body reads with no growth
/// reallocations — and an over-long declared length fails fast before any
/// read.
async fn read_body_capped(response: reqwest::Response, cap: u64) -> Result<Vec<u8>, String> {
    let mut out = match response.content_length() {
        Some(size) if size <= cap => Vec::with_capacity(size as usize),
        Some(size) => {
            return Err(format!(
                "Gateway response of {size} bytes exceeded the {cap}-byte bound"
            ))
        }
        None => Vec::new(),
    };
    let mut response = response;
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if out.len() as u64 + chunk.len() as u64 > cap {
            return Err(format!("Gateway response exceeded the {cap}-byte bound"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub(crate) fn request_timeout(method: &str, path: &str) -> Duration {
    // `POST /swarm` returns 202 immediately (the Big Brain turn runs in a
    // background task), so it takes the short timeout. The per-run
    // snapshot/events/cancel routes are all short. Keep 660s only for the
    // genuinely blocking endpoints: a synchronous chat turn, a background
    // worker run, and the operator-triggered Compact, which makes a one-shot
    // LLM summarization call (bounded by the agent's manual-summary timeout,
    // up to 45s, plus provider retries).
    let long_running = method.eq_ignore_ascii_case("POST")
        && (path.ends_with("/message")
            || path.ends_with("/run")
            || path.ends_with("/runs")
            || path.ends_with("/rerun")
            || path.ends_with("/compact"));
    Duration::from_secs(if long_running { 660 } else { 30 })
}
