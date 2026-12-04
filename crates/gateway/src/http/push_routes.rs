//! The web-push surface (ZCode phone-parity Phase 2): a paired client
//! subscribes its browser's push endpoint against the gateway's VAPID key,
//! unsubscribes to retire it, and reads the public key the subscription
//! needs. Sending happens server-side only — the gateway pages subscriptions
//! on run-terminal and approval-pending (see `crate::push::trigger_payload`).

use super::json_value;
use super::TransportState;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Json;
use serde::Deserialize;

/// `GET /api/v1/push/vapid-key` — the application server key a browser's
/// `pushManager.subscribe` call needs (base64url of the 65-byte uncompressed
/// P-256 point).
pub(super) async fn vapid_key(State(state): State<TransportState>) -> Response {
    json_value(serde_json::json!({
        "public_key": state.push.vapid_public_key(),
    }))
}

#[derive(Deserialize)]
pub struct PushSubscribeRequest {
    endpoint: String,
    keys: PushSubscribeKeys,
}

#[derive(Deserialize)]
pub struct PushSubscribeKeys {
    p256dh: String,
    auth: String,
}

/// `POST /api/v1/push/subscribe` — register the calling client's push
/// subscription. Endpoint-keyed: a re-subscribe replaces the row. The
/// subscription binds to the paired device that made the call (the identity
/// the auth gate inserts for device tokens); a master-token client stores
/// `device_id: null`. Kicking the device deletes its subscriptions.
pub(super) async fn subscribe(
    State(state): State<TransportState>,
    headers: HeaderMap,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
    Json(req): Json<PushSubscribeRequest>,
) -> Response {
    if !req.endpoint.starts_with("https://") {
        return super::json_error(
            axum::http::StatusCode::BAD_REQUEST,
            "push endpoints must be https",
        );
    }
    if req.keys.p256dh.is_empty() || req.keys.auth.is_empty() {
        return super::json_error(
            axum::http::StatusCode::BAD_REQUEST,
            "push subscription keys must not be empty",
        );
    }
    let device_id = identity.map(|axum::Extension(identity)| identity.device_id);
    let user_agent = headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    match state
        .push
        .subscribe(
            req.endpoint,
            device_id,
            req.keys.p256dh,
            req.keys.auth,
            user_agent,
        )
        .await
    {
        Ok(()) => json_value(serde_json::json!({"subscribed": true})),
        Err(error) => super::json_error_message(error),
    }
}

#[derive(Deserialize)]
pub struct PushUnsubscribeRequest {
    endpoint: String,
}

/// `POST /api/v1/push/unsubscribe` — retire one subscription. Unknown
/// endpoints are a no-op success (the browser may have already gone).
pub(super) async fn unsubscribe(
    State(state): State<TransportState>,
    Json(req): Json<PushUnsubscribeRequest>,
) -> Response {
    match state.push.unsubscribe(&req.endpoint).await {
        Ok(_) => json_value(serde_json::json!({"unsubscribed": true})),
        Err(error) => super::json_error_message(error),
    }
}
