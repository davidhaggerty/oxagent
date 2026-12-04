//! REST API endpoints for benchmark authoring, runs, scorecards, and native clients.
//! Also exposes OpenAI-compatible chat endpoints and session-backed runtime controls.

mod benchmark_draft;
mod benchmarks;
mod briefing;
mod canvas;
mod chatgpt_auth;
mod command_center;
mod config_file;
mod delegations;
mod error;
mod feedback;
mod flight_recorder;
mod global_events;
mod goal_routes;
mod mcp;
pub(crate) mod memory_api;
pub(crate) mod messaging;
mod pairing;
mod perf;
mod personas;
mod pier_targets;
mod project_explorer;
mod prompt_drafts;
mod prompt_presets;
mod provider_config;
mod push_routes;
mod recovery_api;
mod router_api;
mod routes;
mod schedule;
mod security_routes;
pub(crate) mod session_api;
mod session_approvals;
mod session_lifecycle;
mod session_overrides;
pub(crate) mod session_title;
mod session_view_state;
mod session_work;
mod session_workspace;
mod skills;
mod swarm_artifacts;
mod swarm_presets_routes;
mod swarm_routes;
mod system;
mod transport_state;
mod usage;
mod voice;
mod web_ui;

// Re-export the response/error helpers so sibling handler modules keep using
// `super::{json_error, json_value, ...}` after they moved into `error`.
pub(crate) use error::{
    json_error, json_error_message, json_feature_disabled, json_not_found, json_response,
    json_value, ErrorStatus,
};
#[cfg(test)]
use runtime::memory::Memory;
pub use transport_state::{SlashOutcome, TransportState};

use axum::{
    extract::{Request, State},
    http::HeaderMap,
    middleware::{self, Next},
    routing::{delete, get, patch, post, put},
    Router,
};
#[cfg(test)]
use chrono::Utc;
#[cfg(test)]
use runtime::agent::AgentPool;
use shared::error::{Error, Result};
#[cfg(test)]
use std::path::PathBuf;

pub use routes::build_rest_router;
#[cfg(test)]
pub(in crate::http) use routes::require_api_key;
#[cfg(test)]
mod tests;
