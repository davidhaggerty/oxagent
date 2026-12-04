//! Operator pairing controls, claim redemption, and device management.

use super::json_error_message;
use super::{json_error, json_response, TransportState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use shared::error::Error;

/// Claim-code + device-name limits for `POST /api/v1/pairing/claim`.
const MAX_DEVICE_NAME_CHARS: usize = 64;

/// The throttle bucket for a claim whose peer address is unknown — a router
/// served without `ConnectInfo` (a test harness, an embedded gateway). One
/// shared bucket still bounds the 6-digit claim space; skipping the check
/// instead would let a wiring change silently unthrottle the only
/// unauthenticated `/api/v1` route.
const UNKNOWN_PEER: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);

#[derive(Debug, Deserialize)]
pub(super) struct ActivityQuery {
    /// Epoch milliseconds; only peers active strictly after this are returned.
    /// Absent means everything the ring holds (the modal's "last paired"
    /// context).
    since: Option<i64>,
}

/// `GET /api/v1/pairing/activity` — the addresses that authenticated against
/// this gateway, newest last. Token-gated like every other route under
/// `/api/v1`; the desktop (loopback) never appears in its own results.
pub(super) async fn pairing_activity(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
    Query(query): Query<ActivityQuery>,
) -> Response {
    if let Some(response) = operator_only(&identity) {
        return response;
    }
    let events = match query.since {
        Some(since) => state.pairing_activity.since(since),
        None => state.pairing_activity.all(),
    };
    json_response(serde_json::json!({ "events": events }))
}

/// The phone-profile guard: a device token marks its client as a restricted
/// `phone`-profile surface, and pairing/device management is the operator's
/// side of the wall — the phone that just claimed a code has no business
/// minting more, watching pairing activity, or kicking its siblings.
fn operator_only(
    identity: &Option<axum::Extension<crate::devices::DeviceIdentity>>,
) -> Option<Response> {
    identity.is_some().then(|| {
        json_error(
            StatusCode::FORBIDDEN,
            "device tokens are phone-profile clients — pairing and device management need the operator's token",
        )
    })
}

// ── per-device pairing (schema v73) ──
//
// Two credential classes: the master token (the operator's, full power) and
// per-device tokens minted through the claim below (revocable one by one —
// the "kick one phone" semantic the master-only world could not express).

#[derive(Debug, Deserialize)]
pub(super) struct ClaimBody {
    code: String,
    #[serde(default)]
    name: Option<String>,
}

/// `POST /api/v1/pairing/code` — the operator surface: mint a 6-digit claim
/// code for the desktop's Pair sheet to show. Master-token gated.
pub(super) async fn issue_pairing_code(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
) -> Response {
    if let Some(response) = operator_only(&identity) {
        return response;
    }
    let (id, code) = state.claim_codes.issue();
    json_response(serde_json::json!({
        "code": code,
        "id": id,
        "expires_in_seconds": crate::devices::CLAIM_CODE_TTL_SECONDS,
    }))
}

/// Cancel only this arm, so a late close cannot disarm a newer sheet.
pub(super) async fn cancel_pairing_code(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
    Path(id): Path<uuid::Uuid>,
) -> Response {
    if let Some(response) = operator_only(&identity) {
        return response;
    }
    state.claim_codes.cancel(id);
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /api/v1/pairing/claim` — the ONE unauthenticated `/api/v1` route, by
/// design: the phone has no credential yet. Its gate is the 6-digit single-use
/// claim code (2-minute TTL) plus a per-peer failure throttle; a leaked code
/// dies with its TTL or its first use, never with the gateway's master
/// identity. Mints the device token — returned exactly once, stored only as a
/// SHA-256 hash.
pub(super) async fn claim_pairing(
    State(state): State<TransportState>,
    // Optional: a router served without connect info (a test harness, an
    // embedded gateway) has no peer to bucket, so it shares one bucket rather
    // than losing the throttle. Production serves with it (server.rs).
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    axum::Json(body): axum::Json<ClaimBody>,
) -> Response {
    let peer_ip = peer.map(|info| info.0.ip());
    let bucket = peer_ip.unwrap_or(UNKNOWN_PEER);
    if !state.claim_rate_limiter.allows(bucket) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(serde_json::json!({
                "error": "too many failed claim attempts; wait and try again"
            })),
        )
            .into_response();
    }
    let Some(claim_id) = state.claim_codes.consume(&body.code) else {
        state.claim_rate_limiter.record_failure(bucket);
        // One message for wrong / expired / already-used — no oracle.
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "invalid or expired claim code" })),
        )
            .into_response();
    };
    let name = body
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .chars()
                .take(MAX_DEVICE_NAME_CHARS)
                .collect::<String>()
        })
        .unwrap_or_else(|| "Phone".to_string());
    let (token, hash) = crate::devices::mint_device_token();
    let device_id = claim_id.to_string();
    let created_at = chrono::Utc::now();
    let record = runtime::memory::DeviceRecord {
        device_id: device_id.clone(),
        name: name.clone(),
        token_hash: hash.clone(),
        created_at,
        last_seen_at: Some(created_at),
        last_ip: peer_ip.map(|ip| ip.to_string()),
        revoked_at: None,
    };
    if let Err(error) = state.runtime.devices().record(record).await {
        return json_error_message(Error::Memory(error.to_string()));
    }
    state.device_registry.register(
        hash,
        crate::devices::DeviceIdentity {
            device_id: device_id.clone(),
            name: name.clone(),
        },
        crate::devices::device_token_expiry(&created_at),
    );
    // One paired device at a time: the claim retires whatever it replaces, so
    // the operator's ledger reads as a device rather than a column of live
    // grants. Retired rows stay (soft revoke) until Clear; their tokens die on
    // the very next request.
    let replaced = retire_predecessors(&state, &device_id).await;
    json_response(serde_json::json!({
        "device_id": device_id,
        "name": name,
        "token": token,
        "created_at": created_at.to_rfc3339(),
        "replaced": replaced,
    }))
}

/// Revoke every live device except the claimant, returning the retired ids.
/// Runs after the new row is recorded, so the claimant is never its own
/// victim; a failed retire is logged rather than failing a claim that already
/// minted a working credential.
async fn retire_predecessors(state: &TransportState, keep: &str) -> Vec<String> {
    retire_live(state, Some(keep), "claim").await
}

/// Revoke every live device row, returning the retired ids. The operator's
/// bulk Kick: rows minted before one-device-at-a-time are otherwise a column
/// of individual destroys, and this Mac authenticates with the master token —
/// which is not a device row — so nothing the operator is holding stops
/// working.
async fn retire_all(state: &TransportState) -> Vec<String> {
    retire_live(state, None, "kick-all").await
}

/// The one retire loop both paths run: soft-revoke, drop the live registry
/// entry, and delete the device's push subscriptions, so a retired token dies
/// on its very next request. `keep` is the id that must survive (the claim's
/// own row); each failure is logged and the rest of the sweep continues.
async fn retire_live(state: &TransportState, keep: Option<&str>, scope: &str) -> Vec<String> {
    let devices = match state.runtime.devices().list().await {
        Ok(devices) => devices,
        Err(error) => {
            tracing::warn!(%error, scope, "device list read failed; devices left live");
            return Vec::new();
        }
    };
    let mut retired = Vec::new();
    for device in devices {
        if Some(device.device_id.as_str()) == keep || device.revoked_at.is_some() {
            continue;
        }
        match state.runtime.devices().revoke(&device.device_id).await {
            Ok(true) => {
                state.device_registry.evict(&device.device_id);
                if let Err(error) = state
                    .runtime
                    .push_subscriptions()
                    .delete_for_device(&device.device_id)
                    .await
                {
                    tracing::warn!(%error, scope, device_id = %device.device_id, "push subscription cleanup failed");
                }
                retired.push(device.device_id);
            }
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, scope, device_id = %device.device_id, "retiring a device failed");
            }
        }
    }
    retired
}

/// `GET /api/v1/devices` — the operator's device list. Token hashes never
/// leave the server; the raw token exists only in the claim response.
pub(super) async fn list_devices(State(state): State<TransportState>) -> Response {
    match state.runtime.devices().list().await {
        Ok(devices) => {
            let devices = devices
                .into_iter()
                .map(|device| {
                    serde_json::json!({
                        "device_id": device.device_id,
                        "name": device.name,
                        "created_at": device.created_at.to_rfc3339(),
                        "expires_at":
                            crate::devices::device_token_expiry(&device.created_at).to_rfc3339(),
                        "last_seen_at": device.last_seen_at.map(|ts| ts.to_rfc3339()),
                        "last_ip": device.last_ip,
                        "revoked_at": device.revoked_at.map(|ts| ts.to_rfc3339()),
                    })
                })
                .collect::<Vec<_>>();
            json_response(serde_json::json!({ "devices": devices }))
        }
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/devices/revoked` — Clear. The durable rows behind the
/// device list's revoked tail: kicks are soft (a kicked device stays
/// auditable on screen), and this is the operator's explicit acknowledgment
/// that drops them. Live credentials are never touched; purging an empty
/// set is a success with `purged: 0`.
pub(super) async fn purge_revoked_devices(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
) -> Response {
    if let Some(response) = operator_only(&identity) {
        return response;
    }
    match state.runtime.devices().purge_revoked().await {
        Ok(purged) => json_response(serde_json::json!({ "purged": purged })),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/devices/:id` — Kick. Soft-revokes the durable row and
/// evicts the live registry entry, so the kicked token fails on its very next
/// request. `404` for an unknown id or an already-revoked device.
pub(super) async fn kick_device(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
    Path(device_id): Path<String>,
) -> Response {
    if let Some(response) = operator_only(&identity) {
        return response;
    }
    match state.runtime.devices().revoke(&device_id).await {
        Ok(true) => {
            state.device_registry.evict(&device_id);
            // Kick hygiene: the device's push subscriptions die with its
            // credential — a kicked phone must not keep receiving pages.
            if let Err(error) = state
                .runtime
                .push_subscriptions()
                .delete_for_device(&device_id)
                .await
            {
                tracing::warn!(%error, device_id = %device_id, "kick: push subscription cleanup failed");
            }
            json_response(serde_json::json!({
                "device_id": device_id,
                "revoked": true,
            }))
        }
        Ok(false) => super::json_not_found("Device", &device_id),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/devices` — Kick all. Retires every live device row in one
/// sweep: the same soft revoke, registry eviction, and push cleanup a single
/// Kick does, for the operator whose list accumulated rows before pairing
/// became one-at-a-time. This Mac's own credential is the master token, not a
/// device row, so the sweep never touches the client running it. Returns
/// `{revoked, device_ids}`; an empty list is a success that revoked nothing.
pub(super) async fn kick_all_devices(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
) -> Response {
    if let Some(response) = operator_only(&identity) {
        return response;
    }
    let device_ids = retire_all(&state).await;
    json_response(serde_json::json!({
        "revoked": device_ids.len(),
        "device_ids": device_ids,
    }))
}
