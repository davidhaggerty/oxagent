//! Operator settings for network escalation and command approval.

use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Deserialize;

use super::{
    error::{json_error, json_value},
    TransportState,
};

fn security_payload(config: &config::Config) -> serde_json::Value {
    serde_json::json!({
        "approved_command_prefixes": config.security.approved_command_prefixes,
        "denied_command_prefixes": config.security.denied_command_prefixes,
        "network_policy": {
            "enabled": config.security.network_policy.enabled,
        },
    })
}

pub(super) async fn get_security_settings(State(state): State<TransportState>) -> Response {
    match state.config_snapshot() {
        Ok(config) => json_value(security_payload(&config)),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct SecuritySettingsRequest {
    network_policy: Option<NetworkPolicyRequest>,
    approved_command_prefixes: Option<Vec<String>>,
    denied_command_prefixes: Option<Vec<String>>,
}

/// Only `enabled` is writable: it is the one field the policy carries, and an
/// absent field leaves the current value alone.
#[derive(Debug, Deserialize)]
pub(super) struct NetworkPolicyRequest {
    enabled: Option<bool>,
}

pub(super) async fn update_security_settings(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
    Json(req): Json<SecuritySettingsRequest>,
) -> Response {
    if req.approved_command_prefixes.is_some() || req.denied_command_prefixes.is_some() {
        if identity.is_some() {
            return json_error(
                StatusCode::FORBIDDEN,
                "Changing command prefixes requires the operator's token",
            );
        }
        if req.network_policy.is_some() {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Update command prefixes and network policy separately",
            );
        }
        if req
            .approved_command_prefixes
            .iter()
            .flatten()
            .any(|prefix| {
                prefix.trim().trim_end_matches('*').trim().is_empty()
                    || prefix.contains(['\n', '\r', '\0'])
            })
        {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Allowed prefixes must be nonempty single-line commands",
            );
        }
        return match state
            .runtime
            .reload(runtime::ConfigEdit::CommandApprovals {
                allow: req.approved_command_prefixes,
                deny: req.denied_command_prefixes,
                add: None,
            })
            .await
        {
            Ok(_) => get_security_settings(State(state)).await,
            Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
        };
    }
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(enabled) = req.network_policy.and_then(|policy| policy.enabled) {
        config.security.network_policy.enabled = enabled;
    }
    match state.apply_config(config).await {
        Ok(()) => match state.config_snapshot() {
            Ok(config) => json_value(security_payload(&config)),
            Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}
