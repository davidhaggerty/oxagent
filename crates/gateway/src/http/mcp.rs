//! MCP (Model Context Protocol) operator surface: the server catalog read
//! plus the enable toggles (master and per-server). Read-only over the live
//! generation; the toggles land through `ConfigEdit::Replace` reloads — the
//! same no-hot-apply path every settings PATCH uses, so a toggle takes effect
//! atomically with the generation swap (new servers spawn, removed ones
//! retire with their generation).

use super::{json_error_message, json_not_found, json_response, json_value, TransportState};
use axum::{
    extract::{Path, State},
    response::Response,
    Json,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub(super) struct SetEnabledRequest {
    enabled: bool,
}

/// `GET /api/v1/mcp/servers` — every configured server merged with its live
/// build-time state (connected/failed/disabled, tool names, error, stderr
/// tail). Listed even when the master gate is off, so the operator can see
/// what is configured before arming it.
pub(super) async fn list_mcp_servers(State(state): State<TransportState>) -> Response {
    let entries = state.runtime.mcp_server_catalog();
    let feature_enabled = state
        .config_snapshot()
        .map(|config| config.mcp.enabled)
        .unwrap_or(false);
    let count = entries.len();
    json_value(serde_json::json!({
        "enabled": feature_enabled,
        "servers": entries,
        "count": count,
    }))
}

/// `PATCH /api/v1/mcp/enabled` — the `[mcp] enabled` master switch. The
/// response echoes the new state; the change is live with the reload.
pub(super) async fn set_mcp_enabled(
    State(state): State<TransportState>,
    Json(request): Json<SetEnabledRequest>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error_message(error.to_string()),
    };
    config.mcp.enabled = request.enabled;
    if let Err(error) = state.apply_config(config).await {
        return json_error_message(error);
    }
    json_response(SetEnabledResponse {
        name: String::new(),
        enabled: request.enabled,
    })
}

/// `PATCH /api/v1/mcp/servers/:name/enabled` — the per-server kill switch.
/// Unknown names are a 404 naming them (config keys are the identity).
pub(super) async fn set_mcp_server_enabled(
    State(state): State<TransportState>,
    Path(name): Path<String>,
    Json(request): Json<SetEnabledRequest>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error_message(error.to_string()),
    };
    let Some(server) = config.mcp.servers.get_mut(&name) else {
        return json_not_found("MCP server", &name);
    };
    server.enabled = request.enabled;
    if let Err(error) = state.apply_config(config).await {
        return json_error_message(error);
    }
    json_response(SetEnabledResponse {
        name,
        enabled: request.enabled,
    })
}

#[derive(Debug, serde::Serialize)]
struct SetEnabledResponse {
    name: String,
    enabled: bool,
}
