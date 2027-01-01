//! Operator settings for Consult (Small-Brain → Big-Brain reach-up).
//!
//! The master switch lives in `[consult] enabled`. A PATCH lands through a
//! config reload (`ConfigEdit::Replace`), the same path every settings route
//! uses, so the `consult` tool is registered or unregistered for runs started
//! after the generation swap. Reads stay available while the switch is off —
//! the off state is exactly what the operator needs to see to turn it back on.

use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Deserialize;

use super::{
    error::{json_error, json_value},
    TransportState,
};

fn consult_payload(config: &config::Config) -> serde_json::Value {
    serde_json::json!({
        "enabled": config.consult.enabled,
    })
}

pub(super) async fn get_consult_settings(State(state): State<TransportState>) -> Response {
    match state.config_snapshot() {
        Ok(config) => json_value(consult_payload(&config)),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ConsultSettingsRequest {
    /// Absent leaves the current value alone.
    enabled: Option<bool>,
}

pub(super) async fn update_consult_settings(
    State(state): State<TransportState>,
    Json(req): Json<ConsultSettingsRequest>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(enabled) = req.enabled {
        config.consult.enabled = enabled;
    }
    match state.apply_config(config).await {
        Ok(()) => match state.config_snapshot() {
            Ok(config) => json_value(consult_payload(&config)),
            Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}
