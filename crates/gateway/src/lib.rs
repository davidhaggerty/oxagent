//! Gateway - authenticated REST/SSE server for control-plane communication:
//! request routing, command execution, and event broadcasting.

pub mod canvas_tickets;
mod config_watch;
pub mod devices;
pub mod event_bus;
mod host_pin;
mod http;
pub mod live_turn;
mod mapping;
pub mod pairing_activity;
mod parent_watch;
pub mod protocol;
pub mod push;
mod server;
pub mod tls_cert;
pub mod view_state;

use axum::{response::IntoResponse, routing::get, Json, Router};
pub use http::{build_rest_router, TransportState};
pub use server::*;

/// Build identity of the binary this crate is linked into: the short git hash
/// `crates/gateway/build.rs` stamped at compile time, or an epoch stamp for a
/// build without git. `/api/v1/info` reports it as `build`, and the CLI prints
/// it beside the version, so one string names the same build on every surface.
pub const BUILD_ID: &str = match option_env!("OXAGENT_BUILD_ID") {
    Some(id) => id,
    None => "dev",
};

/// Health check endpoint
async fn health_check() -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "timestamp": chrono::Utc::now(),
    }))
}

/// Build the router for the gateway
pub(crate) fn build_router(state: TransportState) -> Router {
    Router::new()
        .route("/health", get(health_check))
        .with_state(state)
}
