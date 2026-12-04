//! Harness/recovery profile settings. Profile bodies live in SQLite; prompt
//! text remains in the prompt asset catalog and routes reference asset IDs.

use super::{json_error, json_value, TransportState};
use axum::{extract::State, http::StatusCode, response::Response, Json};
use serde::Deserialize;
use shared::recovery::RecoveryProfile;

fn profile_from_row(
    row: runtime::memory::sqlite::RecoveryProfileRow,
) -> ResponseResult<RecoveryProfile> {
    let routes = serde_json::from_str(&row.routes_json)
        .map_err(|error| format!("invalid stored recovery routes: {error}"))?;
    let profile = RecoveryProfile {
        id: row.id,
        display_name: row.display_name,
        description: row.description,
        routes,
        built_in: row.built_in != 0,
        source_path: row.source_path,
    };
    profile.validate()?;
    Ok(profile)
}

type ResponseResult<T> = Result<T, String>;

fn available_agents(config: &config::Config) -> Vec<serde_json::Value> {
    config
        .multi_agent
        .agents
        .iter()
        .map(|(name, profile)| {
            serde_json::json!({
                "name": name,
                "role": match profile.role {
                    runtime::llm_providers::AgentRole::Big => "big",
                    runtime::llm_providers::AgentRole::Small => "small",
                },
                "model": profile
                    .resolve_provider(&config.multi_agent.connections)
                    .map(|provider| provider.model)
                    .unwrap_or_else(|_| profile.provider.model.clone()),
            })
        })
        .collect()
}

pub(super) async fn get_recovery_settings(State(state): State<TransportState>) -> Response {
    let rows = match state.recovery_service().list_recovery_profiles().await {
        Ok(rows) => rows,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let profiles = match rows
        .into_iter()
        .map(profile_from_row)
        .collect::<ResponseResult<Vec<_>>>()
    {
        Ok(profiles) => profiles,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let active_profile = match state.recovery_service().active_profile_id().await {
        Ok(active) => active,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    json_value(serde_json::json!({
        "active_profile": active_profile,
        "profiles": profiles,
        "available_agents": available_agents(&config),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct RecoverySettingsRequest {
    active_profile: String,
}

pub(super) async fn update_recovery_settings(
    State(state): State<TransportState>,
    Json(request): Json<RecoverySettingsRequest>,
) -> Response {
    if let Err(error) = state
        .recovery_service()
        .set_active_profile_id(request.active_profile.trim())
        .await
    {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    get_recovery_settings(State(state)).await
}
