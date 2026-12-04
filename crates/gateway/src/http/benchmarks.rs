use super::{
    json_error, json_error_message, json_not_found, json_response, json_value, TransportState,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use runtime::memory::{BenchmarkDefinition, BenchmarkRunQuery};
use serde::{Deserialize, Serialize};
use shared::api::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateBenchmarkRequest {
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    benchmark: Option<BenchmarkDefinition>,
    #[serde(default)]
    scaffold: Option<BenchmarkScaffoldRequest>,
    /// Store the suite under this id instead of the template's — a fork: the
    /// same tasks, the suite's own identity, its task ids namespaced to the
    /// new id. A stored definition is immutable once runs exist, so this is
    /// how the current template is measured *beside* a suite's history.
    #[serde(default)]
    new_id: Option<String>,
}

/// Apply the fork to a resolved definition: the same tasks under a new
/// suite id, with the task ids namespaced to it. `None` leaves the
/// definition as it is. An empty id is refused rather than stored under a
/// blank name.
fn apply_fork(
    benchmark: BenchmarkDefinition,
    new_id: Option<&str>,
) -> Result<BenchmarkDefinition, String> {
    let Some(new_id) = new_id else {
        return Ok(benchmark);
    };
    let new_id = new_id.trim();
    if new_id.is_empty() {
        return Err("`new_id` must name the suite the fork is stored as.".to_string());
    }
    Ok(runtime::benchmarks::fork_definition(&benchmark, new_id))
}

#[derive(Debug, Deserialize)]
pub(super) struct BenchmarkScaffoldRequest {
    id: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    /// The new definition's own cell fan-out (1–4). Omitted leaves the
    /// definition with no opinion, so runs inherit the gateway setting.
    #[serde(default)]
    cell_concurrency: Option<i64>,
    #[serde(default)]
    steps: Vec<String>,
    #[serde(default)]
    tasks: Vec<runtime::benchmarks::ScaffoldTask>,
}

/// Maximum number of runs a single list response will return. The store layer
/// re-clamps to 1..=500; this is the public cap exposed to HTTP clients. The
/// analytics explorer pages past it via `offset`. Shared with the chat-side
/// `benchmark_query` tool via `benchmarks::run_query_from_pivot` (DUP-004).
use runtime::benchmarks::BENCHMARK_RUN_PAGE_MAX;
const AGENT_ANALYTICS_MAX: usize = 250;

// Typed response envelopes for the benchmark list/run/result endpoints. These
// serialize in a single pass via `json_response` instead of building a throwaway
// `serde_json::Value` tree (the dominant cost of `serde_json::json!({ ... })`).
// See `http/perf.rs` for the reproducible benchmark (~4x on large payloads).

#[derive(Debug, Serialize)]
struct BenchmarkListResponse {
    benchmarks: Vec<BenchmarkDefinition>,
    benchmark_count: usize,
}

#[derive(Debug, Serialize)]
struct BenchmarkRunListResponse {
    runs: Vec<serde_json::Value>,
    run_count: usize,
}

#[derive(Debug, Serialize)]
struct BenchmarkResultsResponse {
    benchmarks: Vec<BenchmarkDefinition>,
    benchmark_count: usize,
    runs: Vec<runtime::memory::BenchmarkRun>,
    run_count: usize,
    scorecards: Vec<runtime::memory::BenchmarkScorecard>,
    scorecard_count: usize,
    /// Sorted benchmark_ids with at least one run anywhere in the table —
    /// not just this response's windowed `runs`. The desktop's Locked badge
    /// consumes this instead of scanning the window, so a definition whose
    /// only run fell outside the loaded page is still correctly immutable.
    has_runs: Vec<String>,
}

#[derive(Debug, Serialize)]
struct BenchmarkRunResponse {
    run: runtime::memory::BenchmarkRun,
}

#[derive(Debug, Serialize)]
struct BenchmarkDefinitionResponse {
    benchmark: BenchmarkDefinition,
}

#[derive(Debug, Serialize)]
struct CancelBenchmarkRunResponse {
    run_id: String,
    cancelled: bool,
}

/// Body for `POST /api/v1/benchmark-runs/:run_id/tasks/:task_run_id/review`.
/// `verdict` is `pass` or `fail`; `note` is the operator's reason, which the
/// scorecard renders next to the verdict.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewBenchmarkTaskRequest {
    verdict: Option<String>,
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct ReviewBenchmarkTaskResponse {
    run: runtime::memory::BenchmarkRun,
    pending_review: i64,
}

/// Response for `POST /api/v1/benchmark-runs/:run_id/tasks/:task_run_id/retry`.
/// The requeued run rides along so the client repaints from server truth: the
/// cell set and the run status both change at once, and deriving either from a
/// client-side patch is a second source of truth for what the backend wrote.
#[derive(Debug, Serialize)]
struct RetryBenchmarkTaskResponse {
    run: runtime::memory::BenchmarkRun,
    requeued: bool,
}

/// One captured artifact as the app sees it. `content` is inlined for text
/// artifacts inside the cell's inline budget, so the gallery renders a cell
/// with one round trip; a binary or oversized artifact is listed without it and
/// fetched from the raw route instead.
#[derive(Debug, Serialize)]
struct BenchmarkTaskArtifact {
    path: String,
    size: u64,
    mime: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
}

/// `captured: false` is the honest answer for a cell that ran before artifact
/// capture existed (or whose workspace never materialized) — distinct from
/// "captured, and the cell produced no files".
#[derive(Debug, Serialize)]
struct BenchmarkTaskArtifactsResponse {
    run_id: String,
    task_run_id: String,
    captured: bool,
    artifacts: Vec<BenchmarkTaskArtifact>,
    skipped: Vec<runtime::benchmarks::artifacts::SkippedArtifact>,
}

#[derive(Debug, Serialize)]
struct DeleteBenchmarkRunResponse {
    deleted: bool,
    run_id: String,
}

/// Body for `POST /api/v1/benchmark-runs/purge` — the REST reach of the CLI
/// purge (#744). Exactly one scope: `older_than_days` (age-based) or `keep`
/// (count-based: each benchmark keeps its `keep` newest terminal runs).
#[derive(Debug, Deserialize)]
pub(super) struct PurgeBenchmarkRunsRequest {
    older_than_days: Option<u64>,
    keep: Option<u64>,
    dry_run: Option<bool>,
}

#[derive(Debug, Serialize)]
struct CreateFixtureResponse {
    kind: String,
    fixture_ref: String,
    path: String,
}

#[derive(Debug, Serialize)]
struct DeleteBenchmarkResponse {
    deleted: bool,
    benchmark_id: String,
}

#[derive(Debug, Serialize)]
struct DeleteBenchmarkRunsResponse {
    deleted: bool,
    benchmark_id: String,
    deleted_runs: usize,
}

pub(super) async fn list_benchmarks(State(state): State<TransportState>) -> Response {
    match state.benchmark_service().list_definitions().await {
        Ok(benchmarks) => json_response(BenchmarkListResponse {
            benchmark_count: benchmarks.len(),
            benchmarks,
        }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_benchmark_authoring() -> Response {
    json_response(runtime::benchmarks::authoring_metadata())
}

/// The run-target roster: configured provider profiles + `auto`, plus the
/// external `pier:<name>` targets when `[benchmark.pier]` is enabled. This is
/// what the desktop run wizard and the benchmark-control tool offer.
pub(super) async fn list_benchmark_targets(State(state): State<TransportState>) -> Response {
    let generation = state.runtime.generation();
    let Some(broker) = generation.benchmark_control.as_ref() else {
        return json_value(serde_json::json!({ "error": "benchmark_control is disabled" }));
    };
    match broker.list_targets().await {
        // The entries serialize from the broker's `BenchmarkTargetInfo`; the
        // gateway has no `tools` dependency, so the response is built as JSON.
        Ok(targets) => json_response(serde_json::json!({ "targets": targets })),
        Err(error) => json_error_message(error),
    }
}

/// Materialize a known fixture scaffold (see `runtime::benchmarks::fixture_scaffold_files`)
/// into the configured workspace, returning the relative directory to use as a
/// task's `fixture_ref`. This is how a coding benchmark gets a real project to
/// run against: the desktop "Python Coding" starter asks for the
/// `python-coding-project` fixture, the agent then completes the stub, and the
/// task's verification command + expected_output rule score the run.
#[derive(Debug, Deserialize)]
pub(super) struct CreateFixtureRequest {
    kind: String,
    #[serde(default)]
    path: Option<String>,
}

pub(super) async fn create_fixture(
    State(state): State<TransportState>,
    Json(request): Json<CreateFixtureRequest>,
) -> Response {
    let workspace = state.runtime.generation().config.agent.workspace.clone();
    let kind = request.kind.clone();
    let path = request.path.clone();
    // Filesystem materialization is blocking; run it off the Tokio worker
    // thread so a slow disk cannot stall concurrent requests.
    let materialize_result = tokio::task::spawn_blocking(move || {
        runtime::benchmarks::materialize_fixture(&kind, path.as_deref(), &workspace)
    })
    .await;
    let fixture = match materialize_result {
        Ok(Ok(fixture)) => fixture,
        Ok(Err(runtime::benchmarks::MaterializeFixtureError::UnknownKind(message))) => {
            return json_error(StatusCode::NOT_FOUND, message);
        }
        Ok(Err(runtime::benchmarks::MaterializeFixtureError::InvalidPath(message))) => {
            return json_error(StatusCode::BAD_REQUEST, message);
        }
        Ok(Err(runtime::benchmarks::MaterializeFixtureError::Io(message))) => {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, message);
        }
        Err(join_error) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("fixture materialization task failed: {join_error}"),
            );
        }
    };
    json_response(CreateFixtureResponse {
        kind: fixture.kind,
        fixture_ref: fixture.fixture_ref,
        path: fixture.path,
    })
}

pub(super) async fn create_benchmark(
    State(state): State<TransportState>,
    Json(req): Json<CreateBenchmarkRequest>,
) -> Response {
    let inputs = [
        req.template.is_some(),
        req.benchmark.is_some(),
        req.scaffold.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if inputs > 1 {
        return json_value(serde_json::json!({
            "error": "Provide only one of template, benchmark, or scaffold"
        }));
    }

    let scaffold_cell_concurrency = req
        .scaffold
        .as_ref()
        .and_then(|scaffold| scaffold.cell_concurrency);
    let benchmark = match (req.template.as_deref(), req.benchmark, req.scaffold) {
        (Some(template), None, None) => {
            match runtime::benchmarks::benchmark_from_template(template) {
                Some(benchmark) => benchmark,
                None => {
                    return json_value(serde_json::json!({
                        "error": format!("Unknown benchmark template '{}'", template)
                    }))
                }
            }
        }
        (None, Some(benchmark), None) => benchmark,
        (None, None, Some(scaffold)) => {
            if !scaffold.tasks.is_empty() {
                runtime::benchmarks::benchmark_from_scaffold(
                    &scaffold.id,
                    &scaffold.name,
                    scaffold.description,
                    scaffold.tasks,
                )
            } else {
                let steps = scaffold
                    .steps
                    .into_iter()
                    .map(|step| step.trim().to_string())
                    .filter(|step| !step.is_empty())
                    .collect::<Vec<_>>();
                if steps.is_empty() {
                    return json_value(serde_json::json!({
                        "error": "Benchmark scaffold must include at least one step"
                    }));
                }
                runtime::benchmarks::benchmark_from_steps(
                    &scaffold.id,
                    &scaffold.name,
                    scaffold.description,
                    steps,
                )
            }
        }
        (None, None, None) => runtime::benchmarks::default_benchmark(),
        _ => {
            return json_value(serde_json::json!({
                "error": "Provide only one of template, benchmark, or scaffold"
            }));
        }
    };
    // A scaffold carries the new definition's fan-out default; the built-in
    // builders hold no opinion about it, so the handler stamps it here rather
    // than threading an extra argument through every scaffold constructor.
    let mut benchmark = benchmark;
    if let Some(width) = scaffold_cell_concurrency {
        benchmark.cell_concurrency = Some(width);
    }
    // The fork: the same tasks under a new suite id, with the task ids
    // namespaced to it.
    let benchmark = match apply_fork(benchmark, req.new_id.as_deref()) {
        Ok(benchmark) => benchmark,
        Err(error) => {
            return json_value(serde_json::json!({
                "error": error
            }));
        }
    };
    let validation_errors = runtime::benchmarks::validate_definition(&benchmark);
    if !validation_errors.is_empty() {
        return json_value(serde_json::json!({
            "error": "Invalid benchmark definition",
            "details": validation_errors,
        }));
    }

    match state
        .benchmark_service()
        .upsert_definition(benchmark.clone())
        .await
    {
        // upsert_benchmark stamps updated_at and bumps version (on update) and
        // returns the authoritative stored definition — echo that, not the
        // client's input, so the client always sees the real version/timestamp.
        Ok(stored) => json_response(BenchmarkDefinitionResponse { benchmark: stored }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_benchmark(
    State(state): State<TransportState>,
    Path(benchmark_id): Path<String>,
) -> Response {
    match state.benchmark_service().definition(&benchmark_id).await {
        Ok(Some(benchmark)) => json_response(BenchmarkDefinitionResponse { benchmark }),
        Ok(None) => json_not_found("Benchmark", &benchmark_id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn update_benchmark(
    State(state): State<TransportState>,
    Path(benchmark_id): Path<String>,
    Json(benchmark): Json<BenchmarkDefinition>,
) -> Response {
    if benchmark.benchmark_id != benchmark_id {
        return super::json_error(
            StatusCode::BAD_REQUEST,
            "benchmark_id in body does not match path",
        );
    }
    let validation_errors = runtime::benchmarks::validate_definition(&benchmark);
    if !validation_errors.is_empty() {
        return json_value(serde_json::json!({
            "error": "Invalid benchmark definition",
            "details": validation_errors,
        }));
    }
    match state
        .benchmark_service()
        .upsert_definition(benchmark.clone())
        .await
    {
        // upsert_benchmark stamps updated_at and bumps version (on update) and
        // returns the authoritative stored definition — echo that, not the
        // client's input, so the client always sees the real version/timestamp.
        Ok(stored) => json_response(BenchmarkDefinitionResponse { benchmark: stored }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn delete_benchmark(
    State(state): State<TransportState>,
    Path(benchmark_id): Path<String>,
) -> Response {
    // Cancel any in-flight runs for this benchmark before deleting.
    if let Ok(runs) = state
        .benchmark_service()
        .list_runs(BenchmarkRunQuery {
            benchmark_id: Some(benchmark_id.clone()),
            status: Some("running".to_string()),
            limit: 500,
            ..Default::default()
        })
        .await
    {
        for run in &runs {
            state.runtime.cancel_benchmark_run(&run.run_id).await;
        }
    }
    match state
        .benchmark_service()
        .delete_definition(&benchmark_id)
        .await
    {
        Ok(()) => json_response(DeleteBenchmarkResponse {
            deleted: true,
            benchmark_id,
        }),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/benchmarks/:benchmark_id/runs` — delete every run of one
/// benchmark (its edit-unlock). The store keeps a definition immutable while
/// runs reference it, so clearing the run history makes it editable again
/// without touching the definition itself.
pub(super) async fn delete_benchmark_runs(
    State(state): State<TransportState>,
    Path(benchmark_id): Path<String>,
) -> Response {
    // Cancel any in-flight runs for this benchmark before deleting, matching
    // the definition-delete path so a worker never writes rows back after the
    // purge.
    if let Ok(runs) = state
        .benchmark_service()
        .list_runs(BenchmarkRunQuery {
            benchmark_id: Some(benchmark_id.clone()),
            status: Some("running".to_string()),
            limit: 500,
            ..Default::default()
        })
        .await
    {
        for run in &runs {
            state.runtime.cancel_benchmark_run(&run.run_id).await;
        }
    }
    match state
        .benchmark_service()
        .delete_runs_for_benchmark(&benchmark_id)
        .await
    {
        Ok(deleted_runs) => json_response(DeleteBenchmarkRunsResponse {
            deleted: true,
            benchmark_id,
            deleted_runs,
        }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn create_benchmark_run(
    State(state): State<TransportState>,
    Path(benchmark_id): Path<String>,
    Json(req): Json<CreateBenchmarkRunRequest>,
) -> Response {
    if let Err(error) = state.benchmark_service().recover_abandoned().await {
        return json_error_message(error);
    }
    // Route target resolution through the shared service helper so the gateway
    // gets the same unknown-agent validation (and AUTO_AGENT_ID fallback) the
    // CLI gets, instead of a looser hand-rolled copy.
    let agents = state.agent_pool().await;
    let targets = match state
        .benchmark_service()
        .resolve_targets(&agents, &req.agents)
        .await
    {
        Ok(targets) => targets,
        Err(error) => return json_error_message(error),
    };
    // Reject out-of-range temperatures up front rather than silently clamping,
    // so a typo (e.g. 20) doesn't quietly become 2.0. In-range values pass
    // through; a missing field is `None` and means "provider default".
    if let Some(t) = req.temperature {
        if !(0.0..=2.0).contains(&t) {
            return json_error_message(anyhow::anyhow!(
                "temperature {} is out of range; must be between 0.0 and 2.0",
                t
            ));
        }
    }
    // Reject a non-positive max_turns up front. A missing field is `None` and
    // means "use the per-task default" — the runner falls back to each task's
    // own `max_iterations` (2 for reasoning, 4 for coding in OxMark-14).
    if let Some(n) = req.max_turns {
        if n == 0 {
            return json_error_message(anyhow::anyhow!("max_turns must be at least 1"));
        }
    }
    // Reject samples beyond the config ceiling up front. `samples` multiplies
    // executions per cell, so a fat-fingered or agent-supplied value queues
    // unbounded provider spend; the config's default is clamped to the same
    // [1, 8] measurement window (F17).
    if let Some(n) = req.samples {
        if n == 0 {
            return json_error_message(anyhow::anyhow!(
                "samples must be at least 1; omit the field to use the configured default"
            ));
        }
        if n > config::GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES {
            return json_error_message(anyhow::anyhow!(
                "samples {} exceeds the maximum of {} (maj@k beyond that wastes spend \
                 without tightening the CI); use the configured default instead",
                n,
                config::GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES
            ));
        }
    }
    // Reject an unknown reasoning_effort up front — pier targets would ship a
    // pin no provider recognizes. Valid values: the harness's ReasoningEffort
    // levels; omission means "use each pier target's configured pin".
    if let Some(effort) = req.reasoning_effort.as_deref() {
        if shared::types::ReasoningEffort::parse(effort).is_none() {
            return json_error_message(anyhow::anyhow!(
                "reasoning_effort '{effort}' is not one of off|minimal|low|medium|high|max"
            ));
        }
    }
    // Reject an out-of-range cell fan-out up front, the `samples` pattern: the
    // seam clamps the configured default, but a hand-supplied width is the
    // caller's promise, so an impossible one fails loudly instead of quietly
    // becoming something else. Fan-out multiplies CPU and provider contention.
    if let Some(width) = req.cell_concurrency {
        if width == 0 {
            return json_error_message(anyhow::anyhow!(
                "cell_concurrency must be at least 1; omit the field to use the definition's \
                 default (else the configured setting)"
            ));
        }
        if width as usize > config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY {
            return json_error_message(anyhow::anyhow!(
                "cell_concurrency {} exceeds the maximum of {}",
                width,
                config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY
            ));
        }
    }
    start_benchmark_run(
        state,
        benchmark_id,
        targets,
        req.temperature,
        req.samples,
        req.max_turns,
        req.reasoning_effort,
        req.cell_concurrency,
    )
    .await
}

/// Core logic shared by `create_benchmark_run`.
///
/// Seed a `queued` run and return immediately. Runtime-owned workers drain the
/// queue through the shared benchmark runner; the HTTP handler does not spawn
/// an execution task.
#[allow(clippy::too_many_arguments)]
async fn start_benchmark_run(
    state: TransportState,
    benchmark_id: String,
    targets: Vec<String>,
    temperature: Option<f32>,
    samples: Option<u32>,
    max_turns: Option<u32>,
    reasoning_effort: Option<String>,
    cell_concurrency: Option<u32>,
) -> Response {
    let benchmark = match state.benchmark_service().definition(&benchmark_id).await {
        Ok(Some(benchmark)) => benchmark,
        Ok(None) => return json_not_found("Benchmark", &benchmark_id),
        Err(error) => return json_error_message(error),
    };
    let run = match state.benchmark_service().seed_queued_run(
        &benchmark,
        targets,
        temperature,
        samples,
        max_turns,
        reasoning_effort.as_deref(),
        cell_concurrency,
    ) {
        Ok(run) => run,
        Err(error) => return json_error_message(error),
    };
    if let Err(error) = state.benchmark_service().upsert_run(run.clone()).await {
        return json_error_message(error);
    }

    json_response(BenchmarkRunResponse { run })
}

pub(super) async fn cancel_benchmark_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
) -> Response {
    let signalled = state.runtime.cancel_benchmark_run(&run_id).await;
    if signalled {
        // The spawned task will observe the cancel flag and mark the run.
        return json_response(CancelBenchmarkRunResponse {
            run_id,
            cancelled: true,
        });
    }
    // No active handle — flip the stored status directly via the shared
    // service helper (same terminal-state guard the CLI uses). A run that is
    // already terminal is reported as not-cancelled rather than an error, so
    // the endpoint stays idempotent from the caller's view.
    let already_terminal = matches!(
        state.benchmark_service().run(&run_id).await,
        Ok(Some(run)) if runtime::benchmarks::is_terminal(&run.status)
    );
    if already_terminal {
        return json_response(CancelBenchmarkRunResponse {
            run_id,
            cancelled: false,
        });
    }
    match state.benchmark_service().cancel(&run_id).await {
        Ok(Some(_)) => json_response(CancelBenchmarkRunResponse {
            run_id,
            cancelled: true,
        }),
        Ok(None) => json_not_found("Benchmark run", &run_id),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/benchmark-runs/:run_id/tasks/:task_run_id/review` — record an
/// operator's verdict on a human-review cell.
///
/// The qualitative half of OxMark: a task may declare the `human_review` scoring
/// rule, in which case its cell runs to completion and finalizes unscored
/// (`review_state = pending`) instead of being graded by a string match. This
/// route is where a person's verdict enters; the cell then scores 1 or 0 and
/// rejoins the run's pass-rate. The response carries the re-scored run plus
/// `pending_review`, so a client shows how much of the run is still unreviewed
/// without a second read.
pub(super) async fn review_benchmark_task(
    State(state): State<TransportState>,
    Path((run_id, task_run_id)): Path<(String, String)>,
    Json(body): Json<ReviewBenchmarkTaskRequest>,
) -> Response {
    let verdict = match body.score {
        Some(score) if runtime::benchmarks::valid_review_score(score) => format!("score:{score}"),
        Some(_) => {
            return super::json_error(
                StatusCode::BAD_REQUEST,
                "score must be from 1 to 10, one decimal place at most",
            )
        }
        None => match body.verdict.as_deref() {
            Some(verdict) => verdict.to_string(),
            None => return super::json_error(StatusCode::BAD_REQUEST, "provide score (1–10)"),
        },
    };
    let note = body.note;
    match state
        .benchmark_service()
        .review_task(&run_id, &task_run_id, &verdict, note.as_deref())
        .await
    {
        Ok(Some(run)) => json_response(ReviewBenchmarkTaskResponse {
            pending_review: runtime::benchmarks::pending_review_count(&run),
            run,
        }),
        Ok(None) => json_not_found("Benchmark run", &run_id),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/benchmark-runs/:run_id/tasks/:task_run_id/retry` — re-execute
/// one failed cell of a finished run.
///
/// A cell that died of an infrastructure fault (a provider that was not up, a
/// gateway that went away) is not a measurement of the model, and re-running a
/// whole multi-target matrix to recover one column pays for every other column
/// again. This route drops that cell and requeues its run: the worker's resume
/// path executes exactly the cells that are missing, so the retried cell lands
/// in the SAME run — the same scorecard, the same comparison, the same row.
///
/// Refusals are the contract: a run the worker still owns (`queued`/`running`),
/// a cell that is not a failed attempt (`passed`, a `completed` cell awaiting a
/// human-review verdict, or one still live), and an unknown run (404). The
/// response carries the requeued run so the client repaints from server truth —
/// the cell is gone and the status is `queued`.
pub(super) async fn retry_benchmark_task(
    State(state): State<TransportState>,
    Path((run_id, task_run_id)): Path<(String, String)>,
) -> Response {
    match state
        .benchmark_service()
        .retry_cell(&run_id, &task_run_id)
        .await
    {
        Ok(Some(run)) => json_response(RetryBenchmarkTaskResponse {
            run,
            requeued: true,
        }),
        Ok(None) => json_not_found("Benchmark run", &run_id),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/benchmark-runs/:run_id/tasks/:task_run_id/artifacts` — what the
/// cell produced, captured before its isolated workspace was torn down.
///
/// Text artifacts ride inline (bounded by the cell's inline budget) so a client
/// renders a cell from one response; `skipped` carries every refused path with
/// its reason, because a partial view has to say why it is partial.
pub(super) async fn list_benchmark_task_artifacts(
    State(state): State<TransportState>,
    Path((run_id, task_run_id)): Path<(String, String)>,
) -> Response {
    use runtime::benchmarks::artifacts;
    let root = state.benchmark_artifacts_root.as_ref();
    let manifest = match artifacts::read_cell_manifest(root, &run_id, &task_run_id) {
        Ok(manifest) => manifest,
        Err(error) => return json_error_message(error),
    };
    let Some(manifest) = manifest else {
        return json_response(BenchmarkTaskArtifactsResponse {
            run_id,
            task_run_id,
            captured: false,
            artifacts: Vec::new(),
            skipped: Vec::new(),
        });
    };
    let mut budget = artifacts::MAX_INLINE_BYTES;
    let mut entries = Vec::with_capacity(manifest.files.len());
    for artifact in &manifest.files {
        let mut content = None;
        if artifacts::is_text_mime(&artifact.mime) && artifact.size <= budget {
            if let Ok((bytes, _)) =
                artifacts::read_cell_artifact(root, &run_id, &task_run_id, &artifact.path)
            {
                if let Ok(text) = String::from_utf8(bytes) {
                    budget = budget.saturating_sub(artifact.size);
                    content = Some(text);
                }
            }
        }
        entries.push(BenchmarkTaskArtifact {
            path: artifact.path.clone(),
            size: artifact.size,
            mime: artifact.mime.clone(),
            content,
        });
    }
    json_response(BenchmarkTaskArtifactsResponse {
        run_id,
        task_run_id,
        captured: true,
        artifacts: entries,
        skipped: manifest.skipped,
    })
}

/// `GET /api/v1/benchmark-runs/:run_id/tasks/:task_run_id/artifacts/*path` — one
/// artifact's bytes, served with its content type. The path is re-validated
/// inside the cell dir on every read (the manifest is data, not a trust anchor),
/// so a cell cannot point a read outside its own directory.
pub(super) async fn get_benchmark_task_artifact(
    State(state): State<TransportState>,
    Path((run_id, task_run_id, path)): Path<(String, String, String)>,
) -> Response {
    use runtime::benchmarks::artifacts;
    match artifacts::read_cell_artifact(
        state.benchmark_artifacts_root.as_ref(),
        &run_id,
        &task_run_id,
        &path,
    ) {
        Ok((bytes, mime)) => {
            let content_type = axum::http::HeaderValue::from_str(&mime).unwrap_or_else(|_| {
                axum::http::HeaderValue::from_static("application/octet-stream")
            });
            ([(axum::http::header::CONTENT_TYPE, content_type)], bytes).into_response()
        }
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn delete_benchmark_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
) -> Response {
    // Cancel the run first so the scheduler slot is released promptly.
    state.runtime.cancel_benchmark_run(&run_id).await;
    match state.benchmark_service().delete_run(&run_id).await {
        Ok(()) => {
            // The run's produced code lives on in its receipts (tool-call args,
            // changes_diff, base_revision); the workspace dir is disposable.
            let run_id_for_teardown = run_id.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                runtime::benchmarks::teardown_benchmark_workspaces(&run_id_for_teardown, &[]);
            })
            .await
            {
                // The run is already deleted from the bookkeeping; a failed
                // teardown leaks only its workspace dir, and the operator has
                // to be able to see that instead of discovering orphans later.
                tracing::warn!(run_id, error = %error, "benchmark workspace teardown failed");
            }
            json_response(DeleteBenchmarkRunResponse {
                run_id,
                deleted: true,
            })
        }
        Err(error) => json_error_message(error),
    }
}

/// Bulk reclaim: delete terminal benchmark runs (never queued/running —
/// crash recovery re-queues those) through the same audited per-run cascade
/// as DELETE `/benchmark-runs/:run_id`. The REST reach of the CLI purge
/// (#744); an explicit API verb IS the confirmation — the CLI keeps its
/// `confirm_destructive` prompt, a desktop client confirms client-side.
/// `dry_run` lists candidates without deleting. No mid-run confirm: like the
/// CLI, a store failure surfaces loudly (the partial purge is observable via
/// the run list).
pub(super) async fn purge_benchmark_runs(
    State(state): State<TransportState>,
    Json(body): Json<PurgeBenchmarkRunsRequest>,
) -> Response {
    let candidates = match (body.older_than_days, body.keep) {
        (Some(_), Some(_)) | (None, None) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "specify exactly one of `older_than_days` (age-based) or `keep` \
                 (count-based: each benchmark keeps its `keep` newest terminal runs)"
                    .to_string(),
            );
        }
        (Some(days), None) => {
            let cutoff = (chrono::Utc::now() - chrono::Duration::days(days as i64)).to_rfc3339();
            state
                .benchmark_service()
                .terminal_runs_before(&cutoff)
                .await
        }
        (None, Some(keep)) => {
            state
                .benchmark_service()
                .terminal_runs_beyond_keep(keep as usize)
                .await
        }
    };
    let candidates = match candidates {
        Ok(candidates) => candidates,
        Err(error) => return json_error_message(error),
    };
    if body.dry_run.unwrap_or(false) {
        return json_value(serde_json::json!({
            "would_purge": candidates.iter().map(|c| c.run_id.clone()).collect::<Vec<_>>(),
            // Pairing for clients that group the review by definition — the
            // desktop's Storage modal and the CLI's `--json` consumers.
            // Additive: `would_purge` keeps its flat-id shape.
            "candidates": candidates,
            "count": candidates.len(),
        }));
    }
    let mut purged = Vec::with_capacity(candidates.len());
    for candidate in &candidates {
        let run_id = candidate.run_id.clone();
        if let Err(error) = state.benchmark_service().delete_run(&run_id).await {
            return json_error_message(error);
        }
        // The run's produced code lives on in its receipts; the workspace
        // dir is disposable (same teardown as the per-run DELETE).
        let run_id_for_teardown = run_id.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            runtime::benchmarks::teardown_benchmark_workspaces(&run_id_for_teardown, &[]);
        })
        .await
        {
            // Bulk purge keeps going — one failed teardown must not strand
            // the rest of the reclaim — but every leak gets a line in the log.
            tracing::warn!(run_id, error = %error, "benchmark workspace teardown failed");
        }
        purged.push(run_id);
    }
    json_value(serde_json::json!({
        "purged": purged,
        // The same pairing on the real-purge response — a client rendering
        // the outcome can label what went, not just count it.
        "candidates": candidates,
        "count": purged.len(),
    }))
}

pub(super) async fn get_benchmark_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
) -> Response {
    match state.benchmark_service().run(&run_id).await {
        Ok(Some(run)) => json_response(BenchmarkRunResponse { run }),
        Ok(None) => json_not_found("Benchmark run", &run_id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn update_benchmark_run(
    State(state): State<TransportState>,
    Path(run_id): Path<String>,
    Json(body): Json<UpdateBenchmarkRunRequest>,
) -> Response {
    match state
        .benchmark_service()
        .label(&run_id, body.label.as_deref())
        .await
    {
        Ok(Some(run)) => json_response(BenchmarkRunResponse { run }),
        Ok(None) => json_not_found("Benchmark run", &run_id),
        Err(error) => {
            // A length violation surfaces as a 400; everything else is a 500.
            let msg = error.to_string();
            if msg.starts_with("label must be at most") {
                json_error(StatusCode::BAD_REQUEST, msg)
            } else {
                json_error_message(error)
            }
        }
    }
}

pub(super) async fn get_benchmark_analytics(
    State(state): State<TransportState>,
    Query(query): Query<BenchmarkAnalyticsQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(100).min(BENCHMARK_RUN_PAGE_MAX);
    match state
        .analytics_service()
        .compute(BenchmarkRunQuery {
            benchmark_id: query.benchmark_id,
            target_agent: query.target_agent,
            status: query.status,
            limit,
            offset: 0,
        })
        .await
    {
        Ok(analytics) => json_response(analytics),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/agent-analytics` — durable telemetry for interactive agent
/// runs. Unlike benchmark analytics this includes normal chat plus Consult and
/// Swarm child runs, with event-level retry/recovery counts.
pub(super) async fn get_agent_analytics(
    State(state): State<TransportState>,
    Query(query): Query<AgentAnalyticsQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(100).clamp(1, AGENT_ANALYTICS_MAX);
    match state.analytics_service().agent_analytics(limit).await {
        Ok(analytics) => json_response(analytics),
        Err(error) => {
            // A failed read answers 500 and the request's own trace carries
            // the status — but the cause reaches the operator only if the
            // client shows it, and a bare 500 (no body) leaves nobody with
            // anything to act on. The gateway's log is the server's own
            // record of what went wrong, so the route writes it there,
            // naming the route that failed.
            tracing::error!(
                route = "GET /api/v1/agent-analytics",
                limit,
                error = %error,
                "the agent-analytics route failed"
            );
            json_error_message(error)
        }
    }
}

/// `POST /api/v1/benchmark-analytics/pivot` — the exploratory group-by/metric
/// endpoint. The body is a [`BenchmarkPivotQuery`]: a `group_by` dimension, a
/// `metric` to reduce each group to, optional SQL-level filters
/// (`benchmark_id`/`target_agent`/`status`), optional in-process task-run
/// filters (`model`/`provider`), and a `limit`. The aggregator (shared with the
/// chat-side `benchmark_query` tool) validates the dimension/metric strings and
/// returns a clear `400` naming the accepted set on mismatch.
pub(super) async fn pivot_benchmark_analytics(
    State(state): State<TransportState>,
    Json(query): Json<BenchmarkPivotQuery>,
) -> Response {
    // Shared run-query derivation (DUP-004): the chat-side `benchmark_query`
    // tool reduces through the same `run_query_from_pivot`, so the two surfaces
    // can't drift on the limit cap or the filter tuple.
    let run_query = runtime::benchmarks::run_query_from_pivot(&query);
    match state.analytics_service().pivot(run_query, &query).await {
        Ok(pivot) => json_response(pivot),
        Err(error) => json_error_message(error),
    }
}

/// Stamp LIVE spend onto runs that are still going.
///
/// A running cell has no `benchmark_task_runs` row yet — that row is written when
/// the cell finalizes — so its tokens exist only in the per-iteration
/// `agent_run_steps` checkpoint. Without this the detail page's token line stays
/// empty for the whole cell even though the loop is burning tokens. Only
/// `running`/`queued` rows pay the query, and a run whose steps sum to zero keeps
/// no stamp (an unmeasured figure is absent, never a zero).
async fn stamp_live_tokens(state: &TransportState, runs: &mut [runtime::memory::BenchmarkRun]) {
    for run in runs.iter_mut() {
        if run.status != "running" && run.status != "queued" {
            continue;
        }
        if let Ok((prompt, completion, total)) = state
            .runtime
            .store()
            .benchmark_run_live_tokens(&run.run_id)
            .await
        {
            if total > 0 {
                run.metadata["live_tokens"] = serde_json::json!({
                    "prompt_tokens": prompt,
                    "completion_tokens": completion,
                    "total_tokens": total,
                });
            }
        }
    }
}

pub(super) async fn list_benchmark_runs(
    State(state): State<TransportState>,
    Query(query): Query<BenchmarkRunListQuery>,
) -> Response {
    match state
        .analytics_service()
        .list_runs(BenchmarkRunQuery {
            benchmark_id: query.benchmark_id,
            target_agent: query.target_agent,
            status: query.status,
            limit: query.limit.unwrap_or(100).min(BENCHMARK_RUN_PAGE_MAX),
            offset: query.offset.unwrap_or(0),
        })
        .await
    {
        Ok(mut runs) => {
            stamp_live_tokens(&state, &mut runs).await;
            let run_count = runs.len();
            match attach_benchmark_names(&state, runs).await {
                Ok(runs) => json_response(BenchmarkRunListResponse { run_count, runs }),
                Err(error) => json_error_message(error),
            }
        }
        Err(error) => json_error_message(error),
    }
}

/// The analytics explorer's Benchmark column names the SUITE, not the raw id:
/// run rows carry only `benchmark_id`, so the list response injects each
/// run's `benchmark_name` from the definitions the benchmark service holds.
/// A suite whose definition has since been deleted carries no name — the
/// client falls back to the id. (One definitions read per page.)
async fn attach_benchmark_names(
    state: &TransportState,
    runs: Vec<runtime::memory::BenchmarkRun>,
) -> std::result::Result<Vec<serde_json::Value>, shared::Error> {
    let definitions = state.benchmark_service().list_definitions().await?;
    let names: std::collections::HashMap<&str, &str> = definitions
        .iter()
        .map(|definition| (definition.benchmark_id.as_str(), definition.name.as_str()))
        .collect();
    runs.into_iter()
        .map(|run| {
            let mut value = serde_json::to_value(&run)?;
            if let Some(name) = names.get(run.benchmark_id.as_str()) {
                value["benchmark_name"] = serde_json::json!(name);
            }
            Ok(value)
        })
        .collect()
}

pub(super) async fn list_benchmark_results(
    State(state): State<TransportState>,
    Query(query): Query<BenchmarkResultsQuery>,
) -> Response {
    let benchmarks = match state.benchmark_service().list_definitions().await {
        Ok(benchmarks) => match query.benchmark_id.as_deref() {
            Some(benchmark_id) => benchmarks
                .into_iter()
                .filter(|benchmark| benchmark.benchmark_id == benchmark_id)
                .collect::<Vec<_>>(),
            None => benchmarks,
        },
        Err(error) => return json_error_message(error),
    };
    let runs = match state
        .analytics_service()
        .list_runs(BenchmarkRunQuery {
            benchmark_id: query.benchmark_id,
            target_agent: query.target_agent,
            status: query.status,
            limit: query.limit.unwrap_or(100).min(BENCHMARK_RUN_PAGE_MAX),
            offset: 0,
        })
        .await
    {
        Ok(mut runs) => {
            stamp_live_tokens(&state, &mut runs).await;
            runs
        }
        Err(error) => return json_error_message(error),
    };
    let scorecards = if query.include_scorecards {
        let mut scorecards = Vec::new();
        for run in &runs {
            match state
                .benchmark_service()
                .scorecard(&run.run_id, "markdown")
                .await
            {
                Ok(Some(scorecard)) => scorecards.push(scorecard),
                Ok(None) => {}
                Err(error) => return json_error_message(error),
            }
        }
        scorecards
    } else {
        Vec::new()
    };

    let has_runs = match state.analytics_service().benchmark_ids_with_runs().await {
        Ok(ids) => {
            let mut ids: Vec<String> = ids.into_iter().collect();
            ids.sort();
            ids
        }
        Err(error) => return json_error_message(error),
    };

    let benchmark_count = benchmarks.len();
    let run_count = runs.len();
    let scorecard_count = scorecards.len();
    json_response(BenchmarkResultsResponse {
        benchmarks,
        benchmark_count,
        runs,
        run_count,
        scorecards,
        scorecard_count,
        has_runs,
    })
}

#[cfg(test)]
mod tests {
    use super::apply_fork;

    fn run_with_progress(
        task_count: u64,
        scored: usize,
        passed: i64,
    ) -> runtime::memory::BenchmarkRun {
        let mut run = runtime::benchmarks::new_run("bench-1", vec!["auto".to_string()]);
        run.status = "running".to_string();
        run.passed = passed;
        run.failed = scored as i64 - passed;
        run.score = if scored == 0 {
            0.0
        } else {
            passed as f64 / scored as f64
        };
        run.metadata["task_count"] = serde_json::json!(task_count);
        run.metadata["current_task_index"] = serde_json::json!(scored + 1);
        run.metadata["current_task_id"] = serde_json::json!("task-b");
        run.metadata["current_task_name"] = serde_json::json!("Summarize");
        run.metadata["current_target"] = serde_json::json!("auto");
        // Push minimal task-run stubs so `scored` matches task_runs.len().
        for _ in 0..scored {
            run.task_runs.push(runtime::memory::BenchmarkTaskRun {
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,
                estimated_cost_usd: None,
                pricing_revision: None,

                task_run_id: "tr".to_string(),
                run_id: run.run_id.clone(),
                task_id: "task-a".to_string(),
                target_agent: "auto".to_string(),
                requested_agent: None,
                selected_agent: Some("auto".to_string()),
                model: None,
                provider_type: None,
                receipt_id: None,
                status: "passed".to_string(),
                score: 1.0,
                passed: true,
                duration_ms: Some(1200),
                tool_call_count: 0,
                disallowed_tool_attempt_count: 0,
                verification_count: 0,
                verification_failed_count: 0,
                changed_file_count: 0,
                failure_reason: None,
                failure_category: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                scoring_details: serde_json::json!({}),
                review_state: None,
                review_note: None,
                reviewed_at: None,
                created_at: run.created_at,
                updated_at: run.created_at,
            });
        }
        run
    }

    #[test]
    fn the_fork_stores_the_suite_under_its_own_id() {
        // The REST surface carries the fork the chat tool and the CLI have:
        // the same tasks under a new suite id, the task ids namespaced to it.
        let benchmark = runtime::benchmarks::default_benchmark();
        let forked =
            apply_fork(benchmark.clone(), Some("oxmark-14-v10")).expect("the fork applies");
        assert_eq!(forked.benchmark_id, "oxmark-14-v10");
        assert!(forked
            .tasks
            .iter()
            .all(|task| task.task_id.starts_with("oxmark-14-v10:")));
        // No id: the definition is stored as it is.
        let same = apply_fork(benchmark.clone(), None).expect("no fork");
        assert_eq!(same.benchmark_id, benchmark.benchmark_id);
        // An empty id is refused rather than stored under a blank name.
        assert!(apply_fork(benchmark.clone(), Some("  ")).is_err());
    }

    #[test]
    fn progress_payload_reports_counts_and_current_task() {
        // 2 of 14 tasks scored, currently running task #3.
        let run = run_with_progress(14, 2, 1);
        let payload = runtime::benchmarks::run_progress_payload(&run);

        assert_eq!(payload["run_id"], run.run_id);
        assert_eq!(payload["status"], "running");
        assert_eq!(payload["passed"], 1);
        assert_eq!(payload["failed"], 1);
        assert_eq!(payload["scored"], 2);
        assert_eq!(payload["task_count"], 14);
        assert_eq!(payload["current_task_index"], 3);
        assert_eq!(payload["current_task_name"], "Summarize");
        assert_eq!(payload["current_target"], "auto");
    }

    #[test]
    fn clear_current_task_nulls_all_current_fields() {
        let mut run = run_with_progress(14, 2, 1);
        assert_eq!(run.metadata["current_task_index"], 3);
        runtime::benchmarks::clear_current_task(&mut run);
        for key in [
            "current_task_index",
            "current_task_id",
            "current_target",
            "current_task_name",
        ] {
            assert!(
                run.metadata[key].is_null(),
                "{key} should be null after clear_current_task"
            );
        }
    }

    #[test]
    fn progress_payload_handles_missing_task_count() {
        // A run that predates the task_count metadata field should not panic;
        // it reports task_count = 0.
        let mut run = runtime::benchmarks::new_run("bench-1", vec!["auto".to_string()]);
        run.metadata = serde_json::json!({});
        let payload = runtime::benchmarks::run_progress_payload(&run);
        assert_eq!(payload["task_count"], 0);
    }
}
