//! Swarm Crews REST transport handlers.
//!
//! The `/api/v1/swarm-presets*` surface: named, saved swarm launch configs
//! ("Crews") with the roster, per-worker thinking, worker slots, approval
//! mode, child sandbox, apply policy, and wave channel. Crews are **global**
//! (gateway-backed), not per-session. The runtime's `SwarmPresetsService`
//! owns persistence + payload validation; these handlers only map HTTP
//! input/output.

use super::{json_error, json_error_message, json_not_found, json_response, TransportState};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use runtime::swarm_presets::{SwarmPresetRecord, SwarmPresetsService};
use serde::{Deserialize, Serialize};
use shared::swarm::SwarmPresetPayload;

/// A Crew as the API serves it: the row identity plus the typed payload.
#[derive(Debug, Serialize)]
struct CrewEntry {
    id: String,
    name: String,
    payload: SwarmPresetPayload,
    created_at: String,
    updated_at: String,
}

impl CrewEntry {
    fn from_record(record: SwarmPresetRecord) -> Self {
        Self {
            id: record.id,
            name: record.name,
            payload: record.payload,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }
}

#[derive(Debug, Serialize)]
struct ListCrewsResponse {
    crews: Vec<CrewEntry>,
    crew_count: usize,
}

#[derive(Debug, Serialize)]
struct CrewResponse {
    crew: CrewEntry,
}

#[derive(Debug, Serialize)]
struct DeleteCrewResponse {
    deleted: String,
}

/// Body for `POST /api/v1/swarm-presets` and `PATCH /api/v1/swarm-presets/:id`.
/// The name is optional on PATCH (the id in the path wins); on POST it is
/// required and names the saved Crew.
#[derive(Debug, Deserialize)]
pub(super) struct CrewInput {
    name: Option<String>,
    #[serde(flatten)]
    payload: SwarmPresetPayload,
}

fn service(state: &TransportState) -> SwarmPresetsService {
    state.runtime.swarm_presets().clone()
}

pub(super) async fn list_swarm_presets(State(state): State<TransportState>) -> Response {
    let service = service(&state);
    match service.list().await {
        Ok(records) => {
            let crews = records
                .into_iter()
                .map(CrewEntry::from_record)
                .collect::<Vec<_>>();
            let crew_count = crews.len();
            json_response(ListCrewsResponse { crews, crew_count })
        }
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_swarm_preset(
    State(state): State<TransportState>,
    Path(id): Path<String>,
) -> Response {
    let service = service(&state);
    match service.get(&id, None).await {
        Ok(Some(record)) => json_response(CrewResponse {
            crew: CrewEntry::from_record(record),
        }),
        Ok(None) => json_not_found("Crew", &id),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/swarm-presets` — create (or upsert-by-name) a Crew.
pub(super) async fn create_swarm_preset(
    State(state): State<TransportState>,
    Json(input): Json<CrewInput>,
) -> Response {
    let Some(name) = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "name is required when creating a Crew",
        );
    };
    let service = service(&state);
    match service.save(name, input.payload).await {
        Ok(record) => json_response(CrewResponse {
            crew: CrewEntry::from_record(record),
        }),
        Err(error) => json_error_message(error),
    }
}

/// `PATCH /api/v1/swarm-presets/:id` — replace a Crew's stored configuration.
/// The id in the path is authoritative; a body name, when present, must match
/// the row's existing name (renames go through delete + create).
pub(super) async fn update_swarm_preset(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(input): Json<CrewInput>,
) -> Response {
    let service = service(&state);
    let Ok(Some(existing)) = service.get(&id, None).await else {
        return json_not_found("Crew", &id);
    };
    if let Some(name) = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        if name != existing.name {
            return json_error(
                StatusCode::BAD_REQUEST,
                "renaming a Crew is not supported by PATCH; delete and re-create with the new name",
            );
        }
    }
    match service.save(&existing.name, input.payload).await {
        Ok(record) => json_response(CrewResponse {
            crew: CrewEntry::from_record(record),
        }),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/swarm-presets/:id` — delete a Crew (idempotent).
pub(super) async fn delete_swarm_preset(
    State(state): State<TransportState>,
    Path(id): Path<String>,
) -> Response {
    let service = service(&state);
    match service.delete(&id, None).await {
        Ok(()) => json_response(DeleteCrewResponse { deleted: id }),
        Err(error) => json_error_message(error),
    }
}
