//! The external Pier target surface: the `[benchmark.pier.targets]` roster the
//! run wizard reads and edits.
//!
//! A pier target IS configuration — the harness's agent selection, model id,
//! and `--ak` kwargs live in its `args`, which is why an external benchmark
//! could not be run against a new model without hand-editing `config.toml`.
//! These handlers write through the ordinary `ConfigEdit::Replace` reload, so
//! validation, TOML persistence, and the generation swap that rebuilds the
//! target roster happen in one transaction: a saved target is runnable on the
//! next launch, with no restart and no manual edit.

use super::{json_error, json_error_message, json_response, TransportState};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use config::PierTargetConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize)]
struct PierHarnessView {
    /// `[benchmark.pier].enabled` — without it no `pier:<name>` id joins the
    /// run-target roster, whatever targets are configured.
    enabled: bool,
    /// True when every machine-specific path a pier run resolves is set. A host
    /// can hold targets before this is true; it just cannot execute them.
    configured: bool,
    project: String,
    dataset: String,
    datasets: BTreeMap<String, String>,
    runs_dir: String,
    /// A `file:`/`env:`/`keyring:` reference — a pointer, never the secret.
    api_key_ref: Option<String>,
    /// Env var the section's key is written under in the per-run env file, so
    /// the UI can say which provider key a target will actually see.
    api_key_env: String,
    prune_images: bool,
}

#[derive(Debug, Serialize)]
struct PierTargetView {
    /// The roster id a run launch carries (`pier:<name>`).
    id: String,
    name: String,
    /// Display/analytic metadata: Pier owns the sampling that really runs.
    model: String,
    /// The `pier run` arguments — agent selection, model id, `--ak` kwargs.
    args: Vec<String>,
    env: BTreeMap<String, String>,
    /// The configured `--ak reasoning_effort=…` pin, when the target ships one.
    reasoning_effort: Option<String>,
}

#[derive(Debug, Serialize)]
struct PierTargetsResponse {
    harness: PierHarnessView,
    targets: Vec<PierTargetView>,
    count: usize,
    /// Where a save lands. Named so the surface can point at the file it is
    /// writing instead of asking the operator to guess.
    config_path: String,
}

fn targets_response(state: &TransportState, config: &config::Config) -> PierTargetsResponse {
    let pier = &config.benchmark.pier;
    let targets = pier
        .targets
        .iter()
        .map(|(name, target)| PierTargetView {
            id: format!("pier:{name}"),
            name: name.clone(),
            model: target.model.clone(),
            args: target.args.clone(),
            env: target.env.clone(),
            reasoning_effort: target.reasoning_effort_pin(),
        })
        .collect::<Vec<_>>();
    PierTargetsResponse {
        harness: PierHarnessView {
            enabled: pier.enabled,
            configured: !pier.project.as_os_str().is_empty()
                && !pier.runs_dir.as_os_str().is_empty()
                && (!pier.dataset.as_os_str().is_empty() || !pier.datasets.is_empty()),
            project: pier.project.display().to_string(),
            dataset: pier.dataset.display().to_string(),
            datasets: pier
                .datasets
                .iter()
                .map(|(id, path)| (id.clone(), path.display().to_string()))
                .collect(),
            runs_dir: pier.runs_dir.display().to_string(),
            api_key_ref: pier.api_key_ref.clone(),
            api_key_env: pier.api_key_env.clone(),
            prune_images: pier.prune_images,
        },
        count: targets.len(),
        targets,
        config_path: state.config_path.display().to_string(),
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct PierTargetBody {
    /// The config key and the `pier:` id suffix. On an update this may rename.
    name: String,
    /// Display/analytic model id recorded on cells.
    model: String,
    /// `pier run` arguments, exactly as they will be passed.
    args: Vec<String>,
    /// Process env for the harness. Omitted keeps the stored map: an update must
    /// not silently drop env a hand-edited config set.
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

impl PierTargetBody {
    fn into_target(self, previous: Option<&PierTargetConfig>) -> (String, PierTargetConfig) {
        let env = self
            .env
            .or_else(|| previous.map(|target| target.env.clone()))
            .unwrap_or_default();
        (
            self.name.trim().to_string(),
            PierTargetConfig {
                model: self.model.trim().to_string(),
                args: self
                    .args
                    .iter()
                    .map(|arg| arg.trim().to_string())
                    .filter(|arg| !arg.is_empty())
                    .collect(),
                env,
            },
        )
    }
}

/// `GET /api/v1/benchmarks/pier-targets` — the configured external targets with
/// the harness context they run in. An empty roster is a valid answer (the
/// section is off by default); the harness view says why nothing runs.
pub(super) async fn list_pier_targets(State(state): State<TransportState>) -> Response {
    match state.config_snapshot() {
        Ok(config) => json_response(targets_response(&state, &config)),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/benchmarks/pier-targets` — add one target.
///
/// A duplicate name is a 409: config keys are the identity, and silently
/// replacing an existing target would rewrite how an existing run's cells are
/// reproduced.
pub(super) async fn create_pier_target(
    State(state): State<TransportState>,
    Json(body): Json<PierTargetBody>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error_message(error),
    };
    let (name, target) = body.into_target(None);
    if let Err(error) = PierTargetConfig::validate_named(&name, &target) {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    if config.benchmark.pier.targets.contains_key(&name) {
        return json_error(
            StatusCode::CONFLICT,
            format!(
                "benchmark.pier.targets '{name}' already exists — edit it, or pick another name"
            ),
        );
    }
    config.benchmark.pier.targets.insert(name, target);
    apply_targets(&state, config).await
}

/// `PUT /api/v1/benchmarks/pier-targets/:name` — replace one target (optionally
/// renaming it through the body's `name`). An unknown path name is a 404 rather
/// than a create: a typo'd id must not silently materialize a second target.
pub(super) async fn update_pier_target(
    State(state): State<TransportState>,
    Path(current): Path<String>,
    Json(body): Json<PierTargetBody>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error_message(error),
    };
    let Some(previous) = config.benchmark.pier.targets.get(&current).cloned() else {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("benchmark.pier.targets '{current}' not found"),
        );
    };
    let (name, target) = body.into_target(Some(&previous));
    if let Err(error) = PierTargetConfig::validate_named(&name, &target) {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    if name != current && config.benchmark.pier.targets.contains_key(&name) {
        return json_error(
            StatusCode::CONFLICT,
            format!("benchmark.pier.targets '{name}' already exists — pick another name"),
        );
    }
    config.benchmark.pier.targets.remove(&current);
    config.benchmark.pier.targets.insert(name, target);
    apply_targets(&state, config).await
}

/// `DELETE /api/v1/benchmarks/pier-targets/:name`.
///
/// The last target cannot go while the section is enabled: `validate()` requires
/// at least one, so the reload would fail on a config the operator just saved.
/// Refusing here names the way out instead of surfacing a validation error.
pub(super) async fn delete_pier_target(
    State(state): State<TransportState>,
    Path(name): Path<String>,
) -> Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error_message(error),
    };
    if !config.benchmark.pier.targets.contains_key(&name) {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("benchmark.pier.targets '{name}' not found"),
        );
    }
    if config.benchmark.pier.enabled && config.benchmark.pier.targets.len() == 1 {
        return json_error(
            StatusCode::CONFLICT,
            format!(
                "'{name}' is the last external target — `[benchmark.pier] enabled = true` requires \
                 at least one. Add another target first, or turn the section off."
            ),
        );
    }
    config.benchmark.pier.targets.remove(&name);
    apply_targets(&state, config).await
}

/// Activate + persist the edited configuration, then echo the roster the save
/// produced. A validation failure surfaces as the 400 the reload returned, so
/// the client never re-renders a roster the gateway did not accept.
async fn apply_targets(state: &TransportState, config: config::Config) -> Response {
    if let Err(error) = state.apply_config(config).await {
        return json_error_message(error);
    }
    // Read back the live generation rather than echoing the request: the reload
    // is what the next launch resolves against, and it is the only answer that
    // proves the write landed.
    match state.config_snapshot() {
        Ok(config) => json_response(targets_response(state, &config)),
        Err(error) => json_error_message(error),
    }
}
