//! Benchmark run executor — the shared core that drives a benchmark run from
//! queue to scorecard. Both the gateway (for the UI) and the CLI call this.
//!
//! ## Why this lives in `benchmarks`, not `gateway`
//!
//! The executor must not depend on transport state: embedding it in a gateway
//! HTTP handler makes it unreachable from the CLI without running a gateway.
//! Living here means both surfaces share one execution path.
//!
//! ## Abstractions over the agent runtime
//!
//! `benchmarks` does not depend on `agent` (the layering goes the other way:
//! the executor needs scoring/validation, the agent does not need the runner).
//! Two seams bridge that gap:
//!
//! - [`BenchmarkAgentInvoker`] — a trait the caller implements to drive one
//!   benchmark task through an agent. The gateway's impl delegates to
//!   `AgentPool::process_benchmark_message`; the CLI's does the same with its
//!   own pool.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use memory::{
    BenchmarkDefinition, BenchmarkRunQuery, BenchmarkTask, BenchmarkTaskRun, FlightFile,
    FlightReceiptQuery, FlightVerification, MessageAttachment, SessionId, SessionMetadata, Store,
    FAILURE_CATEGORY_ERROR, FAILURE_CATEGORY_TIMEOUT,
};
use shared::apply_project_root;
use shared::command_policy::{CommandPolicy, NetworkPolicy};
use shared::error::{Error, Result};
use shared::types::{wire_temperature, AgentResponse, Message, MessageRole};
use tracing::info;

use crate::{
    reset_workspace_to_baseline, BenchmarkRun, BenchmarkScheduler, PreparedWorkspace,
    WorkspaceStrategy,
};

/// Deep fallback for executions per task cell — used only when a run's
/// metadata carries no `samples` key (legacy rows). Modern runs always get an
/// explicit value stamped at seed time: the config-gated
/// `[gateway.runtime] benchmark_default_samples` (1 — one verdict per cell;
/// raise it for maj@k voting with a confidence interval), or the caller's
/// explicit `--samples`/`samples`.
pub const DEFAULT_BENCHMARK_SAMPLES: u32 = 1;

/// Outcome of a single sample within a multi-sample task cell.
pub(crate) struct SampleOutcome {
    pub(crate) passed: bool,
    pub(crate) failure_category: Option<String>,
    pub(crate) failure_reason: Option<String>,
    /// The sample's own attribution: where its outcome came from
    /// (`model`, `harness`, `timeout`). The cell's attribution follows the
    /// samples', the way the cell's category follows theirs.
    pub(crate) failure_origin: Option<String>,
}

/// The cell's attribution from its samples': the origin the most failed
/// samples carry. A tie reads as the model's — the attribution is the
/// model's unless the record says otherwise — and the order is fixed, so
/// the same samples always read the same way.
fn cell_origin(passed: bool, sample_outcomes: &[SampleOutcome]) -> &'static str {
    if passed {
        return crate::scoring::ORIGIN_MODEL;
    }
    // The order a tie resolves in: the model first, so an ambiguous cell
    // is charged to the model.
    const PRIORITY: [&str; 3] = [
        crate::scoring::ORIGIN_MODEL,
        crate::scoring::ORIGIN_TIMEOUT,
        crate::scoring::ORIGIN_HARNESS,
    ];
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for outcome in sample_outcomes.iter().filter(|outcome| !outcome.passed) {
        if let Some(origin) = outcome.failure_origin.as_deref() {
            *counts.entry(origin).or_insert(0) += 1;
        }
    }
    let mut best: Option<&str> = None;
    let mut best_count = 0usize;
    for origin in PRIORITY {
        let count = counts.get(origin).copied().unwrap_or(0);
        if count > best_count {
            best = Some(origin);
            best_count = count;
        }
    }
    match best {
        Some(crate::scoring::ORIGIN_HARNESS) => crate::scoring::ORIGIN_HARNESS,
        Some(crate::scoring::ORIGIN_TIMEOUT) => crate::scoring::ORIGIN_TIMEOUT,
        // No sample carries an attribution, or the model carries it: the
        // cell is the model's.
        _ => crate::scoring::ORIGIN_MODEL,
    }
}

/// Apply the maj@k verdict to a cell's scored task_run, returning whether the
/// samples passed by majority.
///
/// A cell awaiting a human verdict is left exactly as scoring stamped it —
/// `completed`, unscored, clean failure fields — because a sample majority is
/// not a verdict: overwriting the pending state fabricated a failure for
/// every human-review cell. Only machine-scored cells combine.
pub(crate) fn apply_maj_result(
    scored: &mut BenchmarkTaskRun,
    sample_outcomes: &[SampleOutcome],
    total_samples: u32,
    passed_samples: u32,
) -> bool {
    if scored.review_state.as_deref() == Some(memory::REVIEW_STATE_PENDING) {
        return false;
    }
    // Majority: strictly more than half. For k=1, 1 pass = pass.
    // For k=5, need >= 3 passes.
    let maj_passed = total_samples > 0 && passed_samples * 2 > total_samples;
    scored.passed = maj_passed;
    scored.status = if maj_passed { "passed" } else { "failed" }.to_string();
    scored.score = if total_samples > 0 {
        passed_samples as f64 / total_samples as f64
    } else {
        0.0
    };
    scored.failure_reason = if maj_passed {
        None
    } else if sample_outcomes.iter().all(|s| !s.passed) {
        // All failed — keep the base's failure reason if available.
        scored.failure_reason.clone()
    } else {
        Some(format!(
            "majority vote failed: {passed_samples}/{total_samples} samples passed"
        ))
    };
    scored.failure_category = if maj_passed {
        None
    } else {
        // Use the most common failure category among failed samples.
        sample_outcomes
            .iter()
            .filter_map(|s| s.failure_category.as_deref())
            .fold(HashMap::new(), |mut counts, cat| {
                *counts.entry(cat).or_insert(0u32) += 1;
                counts
            })
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .map(|(cat, _)| cat.to_string())
    };
    // The cell's verdict is the majority's, so the attribution follows the
    // origins the samples ended with: a cell whose samples mostly timed out
    // ran out of time, and a cell whose samples mostly hit a construct the
    // environment refused was refused by the environment. The attribution
    // is the model's unless the record says otherwise.
    scored.scoring_details["failure_origin"] =
        serde_json::json!(cell_origin(scored.passed, sample_outcomes));
    maj_passed
}

/// Pre-computed `(model, provider_type)` facts for each agent, built once by
/// the caller from whatever agent registry it has (gateway: `AgentPool::statuses`).
/// Drives `fill_agent_facts` without the runner needing to name `AgentPool`.
pub type AgentFacts = HashMap<String, (String, String)>;

/// Drives one benchmark task through an agent. Implemented by the caller to
/// bridge to its agent runtime (`AgentPool` in both gateway and CLI).
///
/// The signature mirrors `agent::AgentPool::process_benchmark_message` so the
/// gateway's impl is a straight delegation. The `cancellation` token is the
/// cell's mid-turn stop signal — the same harness contract chat-mode bindings
/// carry — so a lost lease or an operator cancel interrupts the in-flight
/// agent call instead of only taking effect at the next cell/sample boundary.
///
/// `hermetic_instructions` marks a cell whose fixture is the configured
/// workspace itself (`fixture_kind = "inline"`): the scoped agent must strip
/// the workspace-derived instruction-file tiers so the operator's repo
/// conventions never steer a scored run.
///
/// `task_ref` carries the task's `fixture_ref` when one is set — for
/// external-harness targets (`pier:*`) that is the Harbor task directory the
/// foreign harness executes; in-process targets never read it.
#[async_trait::async_trait]
pub trait BenchmarkAgentInvoker: Sync {
    #[allow(clippy::too_many_arguments)]
    async fn process_benchmark_message(
        &self,
        session_id: String,
        user_message: &str,
        task_ref: Option<&str>,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        allowed_tools: &[String],
        allowed_skills: &[String],
        additional_write_roots: &[String],
        harness_features: &[String],
        hermetic_instructions: bool,
        command_policy: &CommandPolicy,
        network_policy: NetworkPolicy,
        temperature_override: Option<f32>,
        max_iterations: Option<i64>,
        turn_text_char_cap: Option<usize>,
        reasoning_effort_override: Option<&str>,
        builtin_tool_names: &[&'static str],
        attachments: &[MessageAttachment],
        allow_tools_on_image_turns: bool,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(Option<String>, AgentResponse)>;
}

/// Resolves a model's list price for the cell efficiency stamp. The
/// benchmarks crate cannot depend on the config crate, so the caller binds
/// it (config `[cost]` override → shared catalog → None). `None` for an
/// unknown model — the cell then freezes no cost and the surface renders
/// "unknown", never an estimate.
pub type PricingResolver =
    Arc<dyn Fn(&str) -> Option<shared::model_catalog::Pricing> + Send + Sync>;

/// The shared benchmark execution context. Both the gateway and the CLI
/// construct one of these and hand it to [`run_benchmark`].
pub struct BenchmarkRunContext<'a> {
    pub memory: Arc<Store>,
    pub scheduler: BenchmarkScheduler,
    pub invoker: &'a dyn BenchmarkAgentInvoker,
    /// Optional host supervisor. Runtime-owned executions register the run
    /// and each task cell here; gateway compatibility callers may omit it.
    pub supervisor: Option<Arc<dyn shared::supervisor::RunSupervisor>>,
    pub generation_id: u64,
    /// The configured workspace root — fallback for tasks without an isolated
    /// fixture workspace. Usually `config.agent.workspace`.
    pub workspace_root: PathBuf,
    /// Durable root for captured cell artifacts (see
    /// [`artifacts::artifacts_root`] — the config dir's sibling, never inside it).
    /// `None` disables capture — a pure scorer asks for no pictures. The runner
    /// copies a cell's changed files here *before* the isolated workspace is
    /// torn down, so a person can look at what the cell built.
    pub artifacts_root: Option<PathBuf>,
    /// Per-model pricing for the efficiency stamp (see [`PricingResolver`]).
    pub pricing: PricingResolver,
    /// How many of a run's task cells may execute at once (clamped `[1, 4]`).
    ///
    /// Cells are independent — own workspace, own session, own receipt — so
    /// this is a throughput knob, not a correctness one. It is *not* free:
    /// parallel cells contend for CPU, disk, and provider capacity, which moves
    /// wall-clock metrics (duration, tokens/sec) without moving token counts.
    /// The runner stamps the value onto the run so a scorecard always says how
    /// it was measured.
    pub cell_concurrency: usize,
}

fn benchmark_swarm_uptake(
    metadata: &SessionMetadata,
    sample_session_id: &str,
) -> Option<serde_json::Value> {
    let ledger = shared::swarm::SwarmLedger::load(metadata)?;
    if ledger.run_id != sample_session_id || ledger.run_totals.children == 0 {
        return None;
    }
    Some(serde_json::json!(ledger.run_totals))
}

/// Copy the base sample's cache quad onto the cell and freeze its cost at
/// the resolved price. The base sample is the same source the token columns
/// read (`score_receipt`'s receipt), so quad, tokens, and cost describe one
/// run. No sample → no run row → no stamp: the cell keeps the cache-unknown
/// defaults and NULL cost, which surfaces render as "n/a"/"unknown".
async fn stamp_cell_efficiency(
    ctx: &BenchmarkRunContext<'_>,
    cell: &mut BenchmarkTaskRun,
    sample_thread: Option<&SessionId>,
) -> Result<()> {
    let Some(thread) = sample_thread else {
        return Ok(());
    };
    let Some(quad) = ctx.memory.read_run_cache_quad(thread).await? else {
        return Ok(());
    };
    cell.cached_input_tokens = quad.cached_input_tokens;
    cell.cache_write_tokens = quad.cache_write_tokens;
    cell.cache_miss_tokens = quad.cache_miss_tokens;
    cell.cache_breakdown_calls = quad.cache_breakdown_calls;
    let Some(model) = cell.model.as_deref().filter(|name| !name.is_empty()) else {
        return Ok(());
    };
    if let Some(pricing) = (ctx.pricing)(model) {
        cell.estimated_cost_usd = Some(pricing.estimate_cost(
            cell.prompt_tokens,
            cell.completion_tokens,
            quad.cached_input_tokens,
            quad.cache_miss_tokens,
        ));
        cell.pricing_revision = Some(pricing.revision());
    }
    Ok(())
}

/// Run a benchmark to completion. Acquires a concurrency slot from the
/// scheduler, promotes the run to "running", executes every task for every
/// target, scores results, persists progress, and finalizes the scorecard.
///
/// The run must already be persisted as "queued" by the caller (who also
/// decides the `run_id` and initial metadata). This function owns it from
/// "running" onward.
pub async fn run_benchmark(
    ctx: &BenchmarkRunContext<'_>,
    benchmark: BenchmarkDefinition,
    mut run: BenchmarkRun,
    targets: Vec<String>,
    temperature: Option<f32>,
    agent_facts: AgentFacts,
) -> Result<()> {
    let run_id = run.run_id.clone();
    let supervised = if let Some(supervisor) = &ctx.supervisor {
        supervisor
            .register(shared::supervisor::RunTicket {
                run_id: run_id.clone(),
                session_id: Some(format!("benchmark:{run_id}")),
                kind: shared::supervisor::RunKind::Benchmark,
                parent_run_id: None,
                generation_id: ctx.generation_id,
                created_at: Utc::now(),
            })
            .await?;
        true
    } else {
        false
    };

    // Register cancellation before acquiring a slot so the run can be
    // cancelled even while queued.
    let cancel_rx = ctx.scheduler.register_cancel(&run_id).await;

    // Acquire a concurrency slot. This claims a row in the shared
    // `benchmark_run_leases` table (the cross-process source of truth) and
    // awaits until one is free.
    let permit = match ctx
        .scheduler
        .acquire(&run_id, Arc::clone(&ctx.memory))
        .await
    {
        Ok(permit) => permit,
        Err(error) => {
            mark_run_failed(&ctx.memory, &mut run, error.to_string()).await;
            finish_supervised_run(ctx, &run_id, shared::supervisor::RunStatus::Failed).await;
            return Ok(());
        }
    };

    // If cancelled while queued, skip execution.
    if *cancel_rx.borrow() {
        mark_run_cancelled(&ctx.memory, &mut run).await;
        drop(permit);
        ctx.scheduler.unregister_cancel(&run_id).await;
        if supervised {
            finish_supervised_run(ctx, &run_id, shared::supervisor::RunStatus::Cancelled).await;
        }
        return Ok(());
    }

    // Persist the temperature override so the scorecard can display it and
    // the task loop can read it back. Round at the write: the launch request
    // carries f32, and `json!(0.7f32)` would store the f64 expansion
    // (0.699999988079071) — every wire consumer sees it raw.
    if let Some(t) = temperature {
        run.metadata["temperature"] = serde_json::json!(wire_temperature(f64::from(t)));
    }

    // A run is being *resumed* when it already has completed task cells (e.g.
    // it was re-queued after a crash/restart). Preserve the original start
    // time and flag it so the scorecard/UI can badge it; the task loop skips
    // any (task_id, target) cell already present in task_runs.
    let is_resume = !run.task_runs.is_empty();
    if is_resume {
        run.metadata["resumed"] = serde_json::json!(true);
        info!(
            run_id = %run.run_id,
            completed = run.task_runs.len(),
            "Resuming benchmark run — skipping already-completed task cells"
        );
    }

    // Promote to "running". Keep the original started_at on a resume so the
    // scorecard's wall-clock duration reflects the whole run, not just this
    // attempt.
    run.status = "running".to_string();
    if !is_resume {
        run.started_at = Utc::now();
    }
    run.updated_at = Utc::now();
    ctx.memory.upsert_benchmark_run(run.clone()).await?;
    // The Command Center reads the supervisor registry, not this row: a run
    // left at its registration status reads "queued" there for the whole
    // flight. Every other run kind flips Running at launch.
    if supervised {
        if let Some(supervisor) = &ctx.supervisor {
            let _ = supervisor
                .transition(&run_id, shared::supervisor::RunStatus::Running)
                .await;
        }
    }

    // Execute the task matrix.
    let result =
        execute_benchmark_run(ctx, benchmark, &mut run, &targets, &agent_facts, &cancel_rx).await;

    // Always unregister the cancel handle and drop the permit so the slot
    // frees even if execution errored.
    ctx.scheduler.unregister_cancel(&run_id).await;
    drop(permit);

    if let Err(error) = &result {
        // An execution error must settle the ROW: the supervisor hears Failed
        // below, but the `benchmark_runs` row is what the explorer, the bench
        // rail, and the scorecard read — a mid-run memory-write failure (a
        // constraint violation, for one) otherwise leaves it `running`
        // forever, contradicting every surface that names its state.
        mark_run_failed(&ctx.memory, &mut run, error.to_string()).await;
    }

    if supervised {
        let status = match &result {
            Ok(()) => match run.status.as_str() {
                // The terminal vocabulary finalize_run writes ("complete" |
                // "partial" | "failed") — never "completed", a word nothing
                // in this table writes.
                "complete" => shared::supervisor::RunStatus::Completed,
                // Fewer cells executed than expected (interrupted; the
                // worker may resume it) — not a harness failure.
                "partial" => shared::supervisor::RunStatus::Interrupted,
                "cancelled" => shared::supervisor::RunStatus::Cancelled,
                _ => shared::supervisor::RunStatus::Failed,
            },
            Err(_) => shared::supervisor::RunStatus::Failed,
        };
        finish_supervised_run(ctx, &run_id, status).await;
    }
    result
}

async fn finish_supervised_run(
    ctx: &BenchmarkRunContext<'_>,
    run_id: &str,
    status: shared::supervisor::RunStatus,
) {
    if let Some(supervisor) = &ctx.supervisor {
        let _ = supervisor.transition(run_id, status).await;
        let _ = supervisor.remove(run_id).await;
    }
}

/// Session metadata for the benchmark harness's own sessions (the execution
/// session and, at samples > 1, each sample-specific session): hidden from
/// session lists (`oxagent.hidden`), channel `benchmark-task`, with the
/// isolated cell workspace stamped as the project root so harness tools
/// (swarm children's `session_workspace`, checkpoint shadow repo, etc.)
/// resolve against the cell workspace, not the config default.
fn benchmark_session_metadata(
    workspace: Option<&str>,
    arm_overrides: Option<&serde_json::Map<String, serde_json::Value>>,
) -> SessionMetadata {
    let mut meta = SessionMetadata::new();
    meta.channel = Some("benchmark-task".to_string());
    meta.metadata
        .insert("oxagent.hidden".to_string(), serde_json::json!(true));
    apply_project_root(&mut meta, workspace);
    // Ablation arms ride as ordinary session overrides (B2): the override
    // tier outranks scoped_benchmark_config, so an arm can move posture (or
    // any admissible lever) while hermeticity stays pinned.
    if let Some(overrides) = arm_overrides {
        for (key, value) in overrides {
            meta.metadata.insert(key.clone(), value.clone());
        }
    }
    meta
}

/// One cell of the run matrix: a task on a target, plus the ordinals that place
/// it in the scorecard.
#[derive(Clone, Copy)]
struct CellJob<'a> {
    target_ordinal: usize,
    task_ordinal: usize,
    target: &'a str,
    task: &'a BenchmarkTask,
}

/// What a cell hands back to the driver.
///
/// Everything run-level — the `task_runs` order, the transcript line, progress
/// persistence, fixture-repo tracking for teardown — is the driver's job, so a
/// cell never touches state the run owns. That is what lets cells run
/// concurrently while the run's own mutations stay sequential.
struct CellOutcome {
    target_ordinal: usize,
    task_ordinal: usize,
    task_label: String,
    /// The cell was cancelled before it finished measuring (a Command Center
    /// cancel of the cell's ticket, or a cancelled run). The driver drops a
    /// cancelled outcome — the run-level precedent: a cell that never ran to
    /// completion was never measured, and booking it as a paid failure would
    /// corrupt the scorecard.
    cell_cancelled: bool,
    task_run: BenchmarkTaskRun,
    /// The fixture repo whose worktrees back this cell, when its workspace was
    /// a git worktree — `teardown_run_workspaces` prunes its admin entries.
    repo_root: Option<String>,
}

/// The cells currently in flight, for the run's live-progress metadata.
///
/// A plain mutex is enough: entries are pushed and popped around a cell's
/// minutes-long execution, so the lock is never held across an await.
#[derive(Default)]
struct LiveCells(std::sync::Mutex<Vec<(u64, serde_json::Value)>>);

impl LiveCells {
    /// Matrix-ordered snapshot of the cells in flight.
    fn snapshot(&self) -> Vec<serde_json::Value> {
        let mut entries = match self.0.lock() {
            Ok(entries) => entries.clone(),
            // A poisoned lock means a cell panicked mid-registration; the
            // snapshot is still readable and the run's cancel path will stop it.
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        entries.sort_by_key(|(ordinal, _)| *ordinal);
        entries.into_iter().map(|(_, value)| value).collect()
    }
}

/// Registers a cell as in flight for its whole lifetime — including the
/// `?`-returns and the cancel path, which is why it is a drop guard.
struct LiveCellGuard<'a> {
    live: &'a LiveCells,
    ordinal: u64,
}

impl<'a> LiveCellGuard<'a> {
    fn register(live: &'a LiveCells, ordinal: u64, entry: serde_json::Value) -> Self {
        if let Ok(mut entries) = live.0.lock() {
            entries.push((ordinal, entry));
        }
        Self { live, ordinal }
    }
}

impl Drop for LiveCellGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.live.0.lock() {
            entries.retain(|(ordinal, _)| *ordinal != self.ordinal);
        }
    }
}

/// The inner task loop: fan the targets × tasks matrix out across
/// `cell_concurrency` slots, invoke the agent per cell, score, persist.
/// Extracted as a separate function so the scheduler lifecycle in
/// [`run_benchmark`] stays readable.
async fn execute_benchmark_run(
    ctx: &BenchmarkRunContext<'_>,
    benchmark: BenchmarkDefinition,
    run: &mut BenchmarkRun,
    targets: &[String],
    agent_facts: &AgentFacts,
    cancel_rx: &crate::CancelReceiver,
) -> Result<()> {
    let session_id = format!("benchmark:{}", run.run_id);
    let total_tasks = benchmark.tasks.len() * targets.len();
    // The cell harness contract: each in-flight agent call carries a
    // `CancellationToken` (the same mid-turn stop signal chat-mode bindings
    // use). The scheduler's `cancel_rx` watch channel is the single in-process
    // cancel source — it flips on operator cancel AND on lease loss (the
    // heartbeat signals it when a lease is reaped). Link a run-level token to
    // it; each cell runs under a child token so a cancel interrupts the
    // current agent call within one OxLoop iteration instead of burning the
    // full `task_timeout`.
    let run_cancellation = tokio_util::sync::CancellationToken::new();
    let cancel_token = &run_cancellation;
    {
        let token = run_cancellation.clone();
        let mut cancel_rx = cancel_rx.clone();
        tokio::spawn(async move {
            loop {
                if *cancel_rx.borrow() {
                    token.cancel();
                    break;
                }
                if cancel_rx.changed().await.is_err() {
                    // Sender dropped (run finalized) — nothing left to cancel.
                    break;
                }
            }
        });
    }
    let temperature_override: Option<f32> = run
        .metadata
        .get("temperature")
        .and_then(|value| value.as_f64())
        .map(|value| value as f32);
    // A run-level max-turns override shadows each task's own `max_iterations`.
    // `None` (field omitted at launch) means "use the per-task default" — 2
    // turns for reasoning tasks, 4 for coding tasks in OxMark-14.
    let max_turns_override: Option<i64> = run
        .metadata
        .get("max_turns")
        .and_then(|value| value.as_u64())
        .map(|value| value as i64);
    // A run-level reasoning-effort override replaces a pier target's
    // configured `--ak reasoning_effort=…` pin for this run only; in-process
    // pool targets ignore it (their provider profiles own the pin).
    let reasoning_effort_override: Option<String> = run
        .metadata
        .get("reasoning_effort")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    // Each task cell runs `sample_count` times. Values above one use maj@k;
    // the default is a single execution for a fast, direct score.
    let sample_count: u32 = run
        .metadata
        .get("samples")
        .and_then(|value| value.as_u64())
        .map(|value| value.max(1) as u32)
        .unwrap_or(DEFAULT_BENCHMARK_SAMPLES);

    // Resume support: cells already present in task_runs (keyed by
    // (task_id, target_agent)) are skipped on this attempt. This lets a run
    // re-queued after a crash/restart continue from where it left off instead
    // of re-executing completed tasks. The set owns its strings so it doesn't
    // hold a borrow on `run` (which is mutated in the loop below).
    let completed_cells: HashSet<(String, String)> = run
        .task_runs
        .iter()
        .map(|tr| (tr.task_id.clone(), tr.target_agent.clone()))
        .collect();
    // Seed the progress cursor with the count already done so current_task_index
    // reflects reality on a resumed run rather than restarting at 0.
    let mut task_index = run.task_runs.len() as u64;

    {
        let memory = ctx.memory.as_ref();
        let mut meta = SessionMetadata::new();
        meta.title = Some(format!("Benchmark: {} ({})", benchmark.name, run.run_id));
        meta.channel = Some("benchmark".to_string());
        meta.metadata
            .insert("oxagent.hidden".to_string(), serde_json::json!(true));
        memory.create_session(session_id.clone(), meta).await?;
        memory
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::System,
                    content: format!(
                        "Starting benchmark run for {} ({} tasks, {} target{}).",
                        benchmark.name,
                        benchmark.tasks.len(),
                        targets.len(),
                        if targets.len() == 1 { "" } else { "s" }
                    ),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }

    // Fixture source repos whose worktrees back this run's cells. Accumulated
    // during cell prep so terminal-state teardown can `git worktree prune` the
    // admin entries `remove_dir_all` leaves behind in `.git/worktrees/`.
    // Shared with the RAII guard so the drop-time teardown sees every repo
    // registered so far, even when the function exits early via `?`.
    let repo_roots: Arc<std::sync::Mutex<HashSet<String>>> =
        Arc::new(std::sync::Mutex::new(HashSet::new()));
    // Ensure workspace teardown on EVERY exit path — success, cancel, error
    // (`?`-returns), and panic. Disarmed after the explicit awaited teardown
    // on the success/cancel paths below.
    let _workspace_guard = RunWorkspaceGuard::new(run.run_id.clone(), Arc::clone(&repo_roots));

    // ── Cell fan-out ──
    // Every cell owns its isolated workspace, its own session, and its own
    // flight receipt, and writes only cell-scoped rows — so the matrix can run
    // wider than one. `cell_concurrency` is a throughput knob, not a
    // correctness one, but it is not free either: parallel cells contend for
    // CPU, disk, and provider capacity, which moves wall-clock metrics
    // (duration, tokens/sec) without moving token counts. Stamping the value on
    // the run keeps a scorecard honest about how it was measured.
    let cell_concurrency = ctx.cell_concurrency.max(1);
    run.metadata["cell_concurrency"] = serde_json::json!(cell_concurrency);
    let run_id = run.run_id.clone();
    let arm_overrides = run
        .metadata
        .get("arm_overrides")
        .and_then(|value| value.as_object())
        .cloned();
    // Workspace preparation is the one step that must not overlap: git takes
    // per-repo `.git/worktrees/` locks, so two `worktree add` calls racing on
    // one fixture repo can fail. The cells themselves still run concurrently —
    // only the prep window is serialized.
    let prep_gate = tokio::sync::Mutex::new(());
    let prep_gate_ref = &prep_gate;
    let live = LiveCells::default();
    let live_ref = &live;
    let benchmark_ref = &benchmark;
    let run_id_ref = run_id.as_str();
    let arm_overrides_ref = arm_overrides.as_ref();
    let session_id_ref = &session_id;
    let reasoning_effort_ref = reasoning_effort_override.as_deref();

    let mut jobs: Vec<CellJob<'_>> = Vec::new();
    for (target_ordinal, target) in targets.iter().enumerate() {
        for (task_ordinal, task) in benchmark.tasks.iter().enumerate() {
            // Resume: cells already scored on a prior attempt keep their verdict.
            // The cell identity is (task_id, target); completed_cells was built
            // from run.task_runs at loop entry.
            if completed_cells.contains(&(task.task_id.clone(), target.clone())) {
                continue;
            }
            jobs.push(CellJob {
                target_ordinal,
                task_ordinal,
                target: target.as_str(),
                task,
            });
        }
    }

    let mut outcomes: Vec<CellOutcome> = Vec::new();
    // Cells the operator cancelled from their board rows — the finalize tail
    // reads this when every cell was cancelled and none measured.
    let mut cell_cancels = 0usize;
    // Cells already on `run` are a resume's completed set — the live merge in
    // the collect arm rebuilds only this attempt's additions on that prefix.
    let resumed_task_runs = run.task_runs.len();
    let mut in_flight = futures::stream::FuturesUnordered::new();
    let mut cursor = 0usize;
    let mut launched = 0u64;
    let mut cancelled = *cancel_rx.borrow();
    loop {
        while !cancelled && in_flight.len() < cell_concurrency && cursor < jobs.len() {
            let job = jobs[cursor];
            cursor += 1;
            launched += 1;
            // `task_index` is seeded with the cells a resumed run already
            // carries, so the transcript numbers continue where it left off.
            let ordinal = task_index + launched;
            in_flight.push(async move {
                let target_ordinal = job.target_ordinal;
                let task_ordinal = job.task_ordinal;
                let target = job.target;
                let task = job.task;
                let task_label = format!(
                    "{} ({}/{})",
                    task.name,
                    task_ordinal + 1,
                    benchmark_ref.tasks.len()
                );
                let execution_session_id = format!(
                    "benchmark-task:{}:{}:{}",
                    run_id_ref, target_ordinal, task_ordinal
                );
                // Registered for the whole cell so the run's live-progress
                // metadata can name every cell in flight, not just one.
                let _live = LiveCellGuard::register(
                    live_ref,
                    ordinal,
                    serde_json::json!({
                        "ordinal": ordinal,
                        "task_id": task.task_id,
                        "task_name": task.name,
                        "target": target,
                    }),
                );
                let prepared_workspace = {
                    let workspace_root = ctx.workspace_root.clone();
                    let task_clone = task.clone();
                    let prep_run_id = run_id_ref.to_string();
                    let _prep = prep_gate_ref.lock().await;
                    match tokio::task::spawn_blocking(move || {
                        prepare_benchmark_task_workspace(
                            &workspace_root,
                            &task_clone,
                            &prep_run_id,
                            target_ordinal,
                            task_ordinal,
                        )
                    })
                    .await
                    {
                        Ok(Ok(workspace)) => workspace,
                        Ok(Err(error_message)) => {
                            append_benchmark_result_message(
                                &ctx.memory,
                                session_id_ref,
                                &task_label,
                                false,
                                Some(&error_message),
                            )
                            .await;
                            let scored = score_failed_task(
                                run_id_ref,
                                task,
                                target,
                                error_message,
                                FAILURE_CATEGORY_ERROR,
                                agent_facts,
                            );
                            return Ok(CellOutcome {
                                target_ordinal,
                                task_ordinal,
                                task_label,
                                cell_cancelled: false,
                                task_run: scored,
                                repo_root: None,
                            });
                        }
                        Err(join_error) => {
                            return Err(Error::Gateway(format!(
                                "workspace preparation task panicked: {join_error}"
                            )))
                        }
                    }
                };
                // Track the fixture repo so teardown can prune its worktree admin
                // entries. Only the git-worktree strategy registers with a parent
                // repo; copy-strategy cells are self-contained and need no prune.
                // The driver collects this from the outcome — cells never touch the
                // run's shared registry.
                let repo_root = prepared_workspace
                    .as_ref()
                    .filter(|workspace| {
                        workspace.workspace_strategy == WorkspaceStrategy::GitWorktree
                    })
                    .and_then(|workspace| crate::git_repo_root(&workspace.project_root));

                {
                    let memory = ctx.memory.as_ref();
                    let mut execution_meta = benchmark_session_metadata(
                        prepared_workspace
                            .as_ref()
                            .map(|workspace| workspace.workspace_path.as_str()),
                        arm_overrides_ref,
                    );
                    // Name the cell. Its title is what the bench pane header, the
                    // Command Center row and any thread list read; the session id
                    // (`benchmark-task:<run>:<t>:<k>`) is an address, not a name.
                    execution_meta.title = Some(format!("{} · {}", task.name, target));
                    memory
                        .create_session(execution_session_id.clone(), execution_meta)
                        .await?;
                    memory
                        .append_message(
                            session_id_ref,
                            Message {
                                reasoning_ms: None,
                                id: None,
                                role: MessageRole::System,
                                content: format!(
                                    "[Task {}/{}] {}\n{}",
                                    task_index,
                                    total_tasks,
                                    task_label,
                                    task.description.as_deref().unwrap_or("")
                                ),
                                timestamp: chrono::Utc::now(),
                                tool_calls: None,
                                tool_results: None,
                                attachments: Vec::new(),
                                tool_call_id: None,
                                reasoning_content: None,
                                model: None,
                                held: false,
                                origin: None,
                            },
                        )
                        .await;
                }

                let cell_run_id =
                    format!("{}:cell:{}:{}", run_id_ref, target_ordinal, task_ordinal);
                let cell_supervised = if let Some(supervisor) = &ctx.supervisor {
                    supervisor
                        .register(shared::supervisor::RunTicket {
                            run_id: cell_run_id.clone(),
                            session_id: Some(execution_session_id.clone()),
                            kind: shared::supervisor::RunKind::BenchmarkCell,
                            parent_run_id: Some(run_id_ref.to_string()),
                            generation_id: ctx.generation_id,
                            created_at: Utc::now(),
                        })
                        .await?;
                    supervisor
                        .transition(&cell_run_id, shared::supervisor::RunStatus::Running)
                        .await?;
                    true
                } else {
                    false
                };

                let prompt = benchmark_prompt(task, task_ordinal + 1, benchmark_ref.tasks.len());
                let task_timeout = task_timeout_duration(task);
                let workspace_path = prepared_workspace
                    .as_ref()
                    .map(|workspace| workspace.workspace_path.clone())
                    .unwrap_or_else(|| ctx.workspace_root.to_string_lossy().to_string());

                // ── Multi-sampling: run k samples, combine via maj@k ──
                // Each sample is an independent agent invocation with its own session
                // id (so flight receipts don't collide) and the cell workspace reset
                // to its fixture baseline (so a later sample cannot read an earlier
                // sample's finished answer). The cell passes when a majority of
                // samples pass. For k=1 this reduces to the original single-shot path.
                let mut sample_outcomes: Vec<SampleOutcome> = Vec::new();
                // The last successfully scored BenchmarkTaskRun from the sample loop;
                // used as the base for the cell's final task_run (its metadata,
                // token counts, receipt_id, etc. carry forward, with `passed` and
                // `score` overwritten by the maj@k result).
                let mut base_scored: Option<BenchmarkTaskRun> = None;
                // The base sample's session id — its agent_runs row is where the
                // efficiency stamp reads the cache quad (same run the base
                // receipt's tokens came from).
                let mut base_thread: Option<SessionId> = None;

                // Each cell runs under a child of the run-level cancellation
                // token. A cancel mid-cell stops the in-flight agent call via the
                // same bindings channel chat mode uses.
                let cell_cancellation = cancel_token.child_token();
                // The cell's supervisor ticket carries its own token — the one a
                // Command Center cancel fires. The loop below reads only the
                // run-level channel, so that token is bridged into the cell's
                // cancellation here; without the bridge a board cancel returns
                // success while the cell keeps running.
                if cell_supervised {
                    if let Some(supervisor) = &ctx.supervisor {
                        if let Some(ticket_token) =
                            supervisor.cancellation_token(&cell_run_id).await
                        {
                            let bridged = cell_cancellation.clone();
                            tokio::spawn(async move {
                                ticket_token.cancelled().await;
                                bridged.cancel();
                            });
                        }
                    }
                }
                for sample_idx in 0..sample_count {
                    // Check cancellation between samples, not just between cells.
                    // Without this, a k=5 cell can burn up to (k-1) × task_timeout
                    // after the user cancels before the outer loop notices. Breaking
                    // here leaves whatever samples have already completed in
                    // `sample_outcomes`; the aggregation below scores them, and the
                    // outer-loop check marks the run cancelled on the next boundary.
                    // A cell-level cancel (the ticket token above) stops the same
                    // way, leaving the run's other cells untouched.
                    if *cancel_rx.borrow() || cell_cancellation.is_cancelled() {
                        break;
                    }
                    // The workspace is prepared once per cell, so every sample
                    // after the first would otherwise open on the previous
                    // sample's artifact: it reads the file, refines it, and the
                    // cell's k "independent" attempts become one attempt
                    // reviewed k times. Restore the fixture first.
                    if sample_idx > 0 {
                        if let Some(workspace) = prepared_workspace.clone() {
                            let reset = tokio::task::spawn_blocking(move || {
                                reset_workspace_to_baseline(&workspace)
                            })
                            .await;
                            let reset_error = match reset {
                                Ok(Ok(())) => None,
                                Ok(Err(error)) => Some(error),
                                Err(join_error) => Some(format!(
                                    "workspace reset task panicked: {join_error}"
                                )),
                            };
                            if let Some(error) = reset_error {
                                // A reset that failed leaves the previous
                                // sample's output in place; sampling on would
                                // score one artifact as several independent
                                // attempts. Stop and record why.
                                tracing::warn!(
                                    run_id = %run_id_ref,
                                    task = %task.name,
                                    sample = sample_idx,
                                    error = %error,
                                    "sample workspace reset failed; stopping this cell's sampling"
                                );
                                sample_outcomes.push(SampleOutcome {
                                    passed: false,
                                    failure_category: Some(FAILURE_CATEGORY_ERROR.to_string()),
                                    failure_reason: Some(format!(
                                        "sample workspace reset failed: {error}"
                                    )),
                                    failure_origin: Some(
                                        crate::scoring::ORIGIN_HARNESS.to_string(),
                                    ),
                                });
                                break;
                            }
                        }
                    }
                    let sample_session_id = if sample_count > 1 {
                        let id = format!("{execution_session_id}:s{sample_idx}");
                        // The sample-specific session is a distinct row that
                        // `process_benchmark_message` creates implicitly — stamp it
                        // with the same cell workspace metadata as the execution
                        // session (see `benchmark_session_metadata` for why the
                        // Project_root stamp matters: found swarm children
                        // resolving the config workspace instead of the cell).
                        let sample_meta =
                            benchmark_session_metadata(Some(&workspace_path), arm_overrides_ref);
                        ctx.memory.create_session(id.clone(), sample_meta).await?;
                        id
                    } else {
                        execution_session_id.clone()
                    };
                    let sample_cancellation = cell_cancellation.child_token();
                    let invocation = ctx.invoker.process_benchmark_message(
                            sample_session_id.clone(),
                            &prompt,
                            task.fixture_ref.as_deref(),
                            "benchmark",
                            Some("benchmark"),
                            Some(target),
                            &task.allowed_tools,
                            &task.allowed_skills,
                            &task.additional_write_roots,
                            &task.harness_features,
                            task.fixture_kind == "inline",
                            &task.command_policy,
                            task.network_policy,
                            temperature_override,
                            max_turns_override.or(task.max_iterations),
                            task.turn_text_char_cap,
                            reasoning_effort_ref,
                            crate::BUILTIN_TOOL_NAMES,
                            &task.attachments,
                            task.allow_tools_on_image_turns,
                            sample_cancellation.clone(),
                        );
                    tokio::pin!(invocation);
                    let (selected, mut response) = match tokio::time::timeout(task_timeout, &mut invocation).await {
                        Ok(Ok(result)) => result,
                        Ok(Err(error)) => {
                            sample_outcomes.push(SampleOutcome {
                                passed: false,
                                failure_category: Some(FAILURE_CATEGORY_ERROR.to_string()),
                                failure_reason: Some(error.to_string()),
                                // The sample never produced a verdict: the
                                // harness's failure, whoever asked.
                                failure_origin: Some(crate::scoring::ORIGIN_HARNESS.to_string()),
                            });
                            // On error, skip receipt/scoring for this sample and
                            // continue to the next sample (if any).
                            continue;
                        }
                        Err(_) => {
                            // Let the cooperative runner close the stream and persist its terminal
                            // event before the next sample gets the worker. Never wait indefinitely
                            // for an invoker that ignores cancellation.
                            sample_cancellation.cancel();
                            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut invocation).await.is_err() {
                                tracing::warn!(session = %sample_session_id, "benchmark sample did not acknowledge deadline cancellation");
                            }
                            // A timed-out cell still owns real filesystem work in its
                            // isolated workspace; capture it before `continue` skips
                            // the receipt/artifact collection on the success path.
                            if let Some(workspace) = &prepared_workspace {
                                let collect_workspace = workspace.workspace_path.clone();
                                let base_revision = workspace.base_revision.clone();
                                let changed_files = tokio::task::spawn_blocking(move || {
                                    crate::collect_changed_files_since(
                                        &collect_workspace,
                                        base_revision.as_deref(),
                                    )
                                })
                                .await
                                .ok()
                                .and_then(|result| result.ok())
                                .unwrap_or_default();
                                if let Some(artifacts_root) = ctx.artifacts_root.clone() {
                                    if !changed_files.is_empty() {
                                        let capture_run = run_id_ref.to_string();
                                        let capture_cell = format!("{}:{}:{}", run_id_ref, target, task.name);
                                        let capture_workspace = std::path::PathBuf::from(&workspace.workspace_path);
                                        let capture_files = changed_files.clone();
                                        let capture_fixture_ref = task.fixture_ref.clone();
                                        let captured = tokio::task::spawn_blocking(move || {
                                            // The fixture's files travel with the
                                            // artifact: a page that imports its
                                            // vendored library is only viewable
                                            // if the bytes sit beside it.
                                            let fixtures = crate::artifacts::fixture_file_list(
                                                &capture_workspace,
                                                capture_fixture_ref.as_deref(),
                                            );
                                            crate::artifacts::capture_cell_artifacts(
                                                &artifacts_root,
                                                &capture_run,
                                                &capture_cell,
                                                Some(&capture_workspace),
                                                &capture_files,
                                                &fixtures,
                                            )
                                        })
                                        .await;
                                        match captured {
                                            Ok(Ok(manifest)) => tracing::warn!(
                                                run_id = %run_id_ref,
                                                task = task.name,
                                                files = manifest.files.len(),
                                                "captured artifacts for a timed-out benchmark cell"
                                            ),
                                            otherwise => tracing::warn!(
                                                run_id = %run_id_ref,
                                                task = task.name,
                                                "artifact capture after timeout failed: {otherwise:?}"
                                            ),
                                        }
                                    }
                                }
                            }
                            sample_outcomes.push(SampleOutcome {
                                passed: false,
                                failure_category: Some(FAILURE_CATEGORY_TIMEOUT.to_string()),
                                failure_reason: Some(format!(
                                    "benchmark task timed out after {} seconds",
                                    task_timeout.as_secs()
                                )),
                                // The cell ran past its deadline: no final
                                // verdict, so the clock's failure.
                                failure_origin: Some(crate::scoring::ORIGIN_TIMEOUT.to_string()),
                            });
                            continue;
                        }
                    };
                    let mut receipt = match ctx
                        .memory
                        .list_flight_receipts(FlightReceiptQuery {
                            thread_id: Some(sample_session_id.clone()),
                            kind: Some("oxloop".to_string()),
                            limit: 1,
                            // The receipt's child evidence (tool calls, approvals)
                            // is what `expected_tools` and the tool-count scoring
                            // rules grade — without it the construct gate sees an
                            // empty tool list and fails every cell as "never
                            // called". Scoring is a single-receipt read, so the
                            // N+1 the flag avoids in list views doesn't apply here.
                            include_children: true,
                            ..Default::default()
                        })
                        .await
                    {
                        Ok(receipts) => receipts.into_iter().next(),
                        Err(error) => {
                            tracing::warn!(
                                run_id = %run_id_ref,
                                task_id = %task.task_id,
                                error = %error,
                                "failed to read flight receipt for task; scoring without receipt"
                            );
                            None
                        }
                    };
                    let verification_results = if task.verification_commands.is_empty() {
                        Vec::new()
                    } else {
                        let verification_workspace = workspace_path.clone();
                        let verification_commands = task.verification_commands.clone();
                        // Bound each verification command by the cell's task
                        // timeout — the same deadline discipline the agent call
                        // already has. A hung build/test runner is killed instead
                        // of wedging the benchmark worker.
                        let verification_timeout = task_timeout;
                        spawn_verification_task("verification", move || {
                            crate::verification::run_verification_commands(
                                &verification_workspace,
                                &verification_commands,
                                verification_timeout,
                            )
                        })
                        .await?
                    };
                    // Collect the cell's filesystem output independently of the
                    // flight receipt. Human-review tasks can finish without a
                    // receipt row (for example after a provider/tool boundary),
                    // but their result still needs durable artifacts before the
                    // isolated workspace is removed.
                    if let Some(workspace) = &prepared_workspace {
                        let collect_workspace = workspace.workspace_path.clone();
                        let base_revision = workspace.base_revision.clone();
                        let (changed_files, head_revision, changes_diff) =
                            tokio::task::spawn_blocking(move || {
                                let files = crate::collect_changed_files_since(
                                    &collect_workspace,
                                    base_revision.as_deref(),
                                )?;
                                let head = crate::collect_head_revision(&collect_workspace);
                                let diff = crate::collect_changes_diff(&collect_workspace)
                                    .ok()
                                    .flatten();
                                Ok::<_, Error>((files, head, diff))
                            })
                            .await
                            .map_err(|join_error| {
                                Error::Gateway(format!(
                                    "changed-file collection task panicked: {join_error}"
                                ))
                            })??;
                        if let Some(artifacts_root) = ctx.artifacts_root.clone() {
                            let capture_root = artifacts_root;
                            let capture_run = run_id_ref.to_string();
                            let capture_cell = format!("{}:{}:{}", run_id_ref, target, task.name);
                            let capture_workspace =
                                std::path::PathBuf::from(&workspace.workspace_path);
                            let capture_files = changed_files.clone();
                            let capture_fixture_ref = task.fixture_ref.clone();
                            let captured = tokio::task::spawn_blocking(move || {
                                // Fixture files travel with the artifact so a
                                // page's `./vendor/...` imports resolve beside it.
                                let fixtures = crate::artifacts::fixture_file_list(
                                    &capture_workspace,
                                    capture_fixture_ref.as_deref(),
                                );
                                crate::artifacts::capture_cell_artifacts(
                                    &capture_root,
                                    &capture_run,
                                    &capture_cell,
                                    Some(&capture_workspace),
                                    &capture_files,
                                    &fixtures,
                                )
                            })
                            .await;
                            match captured {
                                Ok(Ok(manifest)) => tracing::debug!(
                                    run_id = %run_id_ref,
                                    task = %task.name,
                                    files = manifest.files.len(),
                                    skipped = manifest.skipped.len(),
                                    "captured benchmark cell artifacts"
                                ),
                                Ok(Err(error)) => tracing::warn!(
                                    run_id = %run_id_ref,
                                    task = %task.name,
                                    "artifact capture failed: {error}"
                                ),
                                Err(join_error) => tracing::warn!(
                                    run_id = %run_id_ref,
                                    task = %task.name,
                                    "artifact capture task panicked: {join_error}"
                                ),
                            }
                        }
                        if let Some(receipt) = &mut receipt {
                            receipt.workspace_path = Some(workspace.workspace_path.clone());
                            receipt.branch_name = workspace.branch_name.clone();
                            receipt.base_revision = workspace.base_revision.clone();
                            receipt.head_revision = head_revision;
                            receipt.changed_file_count = changed_files.len();
                            receipt.changes_diff = changes_diff;
                            receipt.files = changed_files
                                .into_iter()
                                .enumerate()
                                .map(|(ordinal, path)| FlightFile {
                                    receipt_id: receipt.receipt_id.clone(),
                                    ordinal,
                                    path,
                                    change_kind: "changed".to_string(),
                                })
                                .collect();
                            receipt.metadata["workspace_strategy"] =
                                serde_json::json!(match workspace.workspace_strategy {
                                    WorkspaceStrategy::GitWorktree => "detached_git_worktree",
                                    WorkspaceStrategy::Copy => "copy",
                                });
                        }
                    }
                    // ── Render check + bounded nudges ──
                    // An HTML-artifact cell can fail invisibly: the file
                    // exists and reads fine, but the page renders blank
                    // because its script dies on load. When the task opts in,
                    // load each target in a hermetic headless browser (all
                    // DNS blackholed — no CDN, no host fetches of
                    // model-written pages) and, while nudge budget remains,
                    // send a follow-up message on the SAME sample session
                    // naming the failure, so the agent fixes its own output
                    // before scoring. Record-only: the final verdict stays
                    // with the review, and a machine without a browser skips
                    // the check without failing the cell.
                    let mut render_rounds: Vec<serde_json::Value> = Vec::new();
                    if let Some(render_check) = task.render_check.clone() {
                        let mut nudges_used = 0usize;
                        loop {
                            if *cancel_rx.borrow() || cell_cancellation.is_cancelled() {
                                break;
                            }
                            let targets = crate::render_check::target_files(
                                std::path::Path::new(&workspace_path),
                                &render_check.files,
                            );
                            if targets.is_empty() {
                                break;
                            }
                            let check_workspace = workspace_path.clone();
                            let check_targets = targets.clone();
                            let check_hosts = render_check.allow_hosts.clone();
                            let outcomes = spawn_verification_task("render-check", move || {
                                check_targets
                                    .iter()
                                    .map(|file| {
                                        crate::render_check::check_html(
                                            std::path::Path::new(&check_workspace),
                                            file,
                                            &check_hosts,
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .await
                            .unwrap_or_else(|error| {
                                tracing::warn!(error = %error, "render-check task panicked; skipping");
                                Vec::new()
                            });
                            if outcomes.is_empty() {
                                break;
                            }
                            let all_rendered = outcomes.iter().all(|outcome| outcome.rendered);
                            // A check that never ran (no browser on the
                            // machine) is a skip, not a failure: nudging on
                            // it would blame the model for the environment.
                            // A check the browser could not finish (no
                            // screenshot inside its budget) is equally not a
                            // verdict — a page heavy enough to starve a
                            // software-GL browser still works on a real one.
                            let check_ran = outcomes
                                .iter()
                                .any(|outcome| outcome.browser_available && !outcome.inconclusive);
                            render_rounds.push(serde_json::json!({
                                "round": nudges_used,
                                "nudged": false,
                                "outcomes": outcomes,
                            }));
                            if !check_ran || all_rendered || nudges_used >= render_check.max_nudges {
                                break;
                            }
                            // Nudge: one more turn on the same sample session,
                            // carrying the failure the agent could not see.
                            let message = crate::render_check::nudge_message(&outcomes);
                            nudges_used += 1;
                            if let Some(round) = render_rounds.last_mut() {
                                round["nudged"] = serde_json::json!(true);
                            }
                            let nudge_call = ctx.invoker.process_benchmark_message(
                                sample_session_id.clone(),
                                &message,
                                task.fixture_ref.as_deref(),
                                "benchmark",
                                Some("benchmark"),
                                Some(target),
                                &task.allowed_tools,
                                &task.allowed_skills,
                                &task.additional_write_roots,
                                &task.harness_features,
                                task.fixture_kind == "inline",
                                &task.command_policy,
                                task.network_policy,
                                temperature_override,
                                max_turns_override.or(task.max_iterations),
                            task.turn_text_char_cap,
                                reasoning_effort_ref,
                                crate::BUILTIN_TOOL_NAMES,
                                &task.attachments,
                                task.allow_tools_on_image_turns,
                                cell_cancellation.clone(),
                            );
                            match tokio::time::timeout(task_timeout, nudge_call).await {
                                Ok(Ok((_, nudge_response))) => {
                                    response = nudge_response;
                                }
                                Ok(Err(error)) => {
                                    tracing::warn!(
                                        run_id = %run_id_ref,
                                        task = %task.name,
                                        error = %error,
                                        "render-check nudge turn failed; scoring the pre-nudge response"
                                    );
                                    break;
                                }
                                Err(_) => {
                                    tracing::warn!(
                                        run_id = %run_id_ref,
                                        task = %task.name,
                                        "render-check nudge turn timed out; scoring the pre-nudge response"
                                    );
                                    break;
                                }
                            }
                        }
                    }
                    let mut scored = crate::score_response(
                        run_id_ref,
                        task,
                        target,
                        selected,
                        receipt.as_ref(),
                        &response.content,
                        &verification_results,
                    );
                    if task.harness_features.iter().any(|feature| feature == "swarm") {
                        let uptake = ctx.memory.get_session_metadata(&sample_session_id).await
                            .and_then(|metadata| benchmark_swarm_uptake(&metadata, &sample_session_id));
                        scored.scoring_details["swarm_uptake"] = serde_json::json!(uptake);
                    }
                    if !render_rounds.is_empty() {
                        scored.scoring_details["render_check"] = serde_json::json!({
                            "rounds": render_rounds,
                            "final_rendered": render_rounds
                                .last()
                                .and_then(|round| round["outcomes"].as_array())
                                .map(|outcomes| {
                                    outcomes.iter().all(|outcome| {
                                        outcome["rendered"].as_bool().unwrap_or(false)
                                    })
                                })
                                .unwrap_or(false),
                        });
                    }
                    // Persist verification results to the receipt (for the flight
                    // recorder UI). Only for the first sample to avoid duplicate
                    // verification rows across samples.
                    if base_scored.is_none() {
                        if let Some(receipt) = &mut receipt {
                            let base_ordinal = receipt.verifications.len();
                            receipt.verifications.extend(
                                verification_results
                                    .iter()
                                    .enumerate()
                                    .map(|(offset, result)| FlightVerification {
                                        receipt_id: receipt.receipt_id.clone(),
                                        ordinal: base_ordinal + offset,
                                        command: result.command.clone(),
                                        success: result.success,
                                        exit_code: result.exit_code,
                                        output: memory::storage_compaction::bound_verification_output(
                                            result.output.clone(),
                                        ),
                                        executed_at: result.executed_at,
                                    }),
                            );
                            receipt.verification_count = receipt.verifications.len();
                            receipt.verification_failed_count = receipt
                                .verifications
                                .iter()
                                .filter(|item| !item.success)
                                .count();
                            receipt.updated_at = Utc::now();
                            ctx.memory.upsert_flight_receipt(receipt.clone()).await?;
                        }
                    }
                    sample_outcomes.push(SampleOutcome {
                        passed: scored.passed,
                        failure_category: scored.failure_category.clone(),
                        failure_reason: scored.failure_reason.clone(),
                        // The sample's own attribution, as the scorer
                        // stamped it: a sample whose construct the
                        // environment refused is the harness's.
                        failure_origin: scored
                            .scoring_details
                            .get("failure_origin")
                            .and_then(|origin| origin.as_str())
                            .map(str::to_string),
                    });
                    // Keep the first scored task_run as the base for the cell.
                    if base_scored.is_none() {
                        base_scored = Some(scored);
                        base_thread = Some(sample_session_id.clone());
                    }
                }

                // ── Combine samples into one task_run via maj@k ──
                let total_samples = sample_outcomes.len() as u32;
                let passed_samples = sample_outcomes.iter().filter(|s| s.passed).count() as u32;

                let mut scored = if let Some(base) = base_scored {
                    base
                } else {
                    // All samples errored/timed out — produce a failed task_run
                    // with the last failure reason.
                    let last_reason = sample_outcomes
                        .last()
                        .and_then(|s| s.failure_reason.clone())
                        .unwrap_or_else(|| "all samples failed to execute".to_string());
                    let last_category = sample_outcomes
                        .last()
                        .and_then(|s| s.failure_category.as_deref())
                        .unwrap_or(FAILURE_CATEGORY_ERROR);
                    crate::score_receipt(
                        run_id_ref,
                        task,
                        target,
                        None,
                        None,
                        Some(last_reason),
                        Some(last_category),
                        &[],
                    )
                };
                // Apply maj@k result and record per-sample details. A cell
                // awaiting human review is left untouched (see the helper) —
                // the samples still land in scoring_details for the reviewer.
                let maj_passed =
                    apply_maj_result(&mut scored, &sample_outcomes, total_samples, passed_samples);
                // Store per-sample outcomes in scoring_details for the UI/CLI.
                scored.scoring_details["samples"] = serde_json::json!({
                    "count": total_samples,
                    "passed": passed_samples,
                    "maj_passed": maj_passed,
                    "outcomes": sample_outcomes.iter().map(|s| {
                        serde_json::json!({
                            "passed": s.passed,
                            "failure_category": s.failure_category,
                            "failure_reason": s.failure_reason,
                        })
                    }).collect::<Vec<_>>(),
                });

                fill_agent_facts(&mut scored, agent_facts);
                stamp_cell_efficiency(ctx, &mut scored, base_thread.as_ref()).await?;
                if cell_supervised {
                    if let Some(supervisor) = &ctx.supervisor {
                        // A cancelled cell never measured anything: its ticket
                        // ends Cancelled rather than a scored pass/fail, the
                        // board row clears, and the outcome below is flagged so
                        // the driver drops it instead of booking a verdict.
                        let status = if cell_cancellation.is_cancelled() {
                            shared::supervisor::RunStatus::Cancelled
                        } else if scored.passed {
                            shared::supervisor::RunStatus::Completed
                        } else {
                            shared::supervisor::RunStatus::Failed
                        };
                        let _ = supervisor.transition(&cell_run_id, status).await;
                        let _ = supervisor.remove(&cell_run_id).await;
                    }
                }
                Ok::<CellOutcome, Error>(CellOutcome {
                    target_ordinal,
                    task_ordinal,
                    task_label,
                    cell_cancelled: cell_cancellation.is_cancelled(),
                    task_run: scored,
                    repo_root,
                })
            });
        }
        // A cancelled run stops launching at once. Cells already in flight
        // finish against the cancelled token, and their verdicts are dropped:
        // a cell that never ran to completion was never measured, so booking it
        // as a paid failure would corrupt the scorecard.
        //
        // Verdicts surface as their cells land: the run row is rewritten per
        // completion so the queue card, matrix, and result messages show a
        // finished cell at its own finish rather than after the slowest one,
        // and the in-flight snapshot ticks so lanes read "running" from
        // launch. This loop is the only writer of live state — collecting
        // silently until the whole fan-out drained made a run read 0 of N for
        // its entire wall clock.
        let mut progress_ticker = tokio::time::interval(Duration::from_secs(5));
        progress_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        match tokio::select! {
            outcome = futures::StreamExt::next(&mut in_flight) => outcome,
            _ = progress_ticker.tick() => {
                if !cancelled {
                    run.metadata["current_cells"] = serde_json::json!(live.snapshot());
                    persist_benchmark_progress(ctx, run).await?;
                }
                continue;
            }
        } {
            Some(Ok(outcome)) => {
                cancelled = *cancel_rx.borrow();
                let CellOutcome {
                    target_ordinal,
                    task_ordinal,
                    task_label,
                    cell_cancelled,
                    task_run,
                    repo_root,
                } = outcome;
                // The fixture repo is registered even for a dropped outcome:
                // teardown prunes its worktree admin entries whether or not a
                // verdict landed.
                if let Some(repo_root) = repo_root {
                    if let Ok(mut roots) = repo_roots.lock() {
                        roots.insert(repo_root);
                    }
                }
                // A cancelled run stops booking at once; a cell cancelled from
                // its board row was never measured, so its non-verdict drops
                // the same way. Both still land the fixture teardown above.
                if cancelled || cell_cancelled {
                    if cell_cancelled {
                        cell_cancels += 1;
                    }
                    continue;
                }
                let passed = task_run.passed;
                let failure = task_run.failure_reason.clone();
                let target = task_run.target_agent.clone();
                let task_id = task_run.task_id.clone();
                let label = task_label.clone();
                outcomes.push(CellOutcome {
                    target_ordinal,
                    task_ordinal,
                    task_label,
                    cell_cancelled,
                    task_run,
                    repo_root: None,
                });
                // Matrix order, not completion order: the merged run reads the
                // same at any `cell_concurrency`.
                outcomes.sort_by_key(|outcome| (outcome.target_ordinal, outcome.task_ordinal));
                run.task_runs.truncate(resumed_task_runs);
                run.task_runs
                    .extend(outcomes.iter().map(|o| o.task_run.clone()));
                task_index += 1;
                run.metadata["current_task_index"] = serde_json::json!(task_index);
                run.metadata["current_task_id"] = serde_json::json!(task_id);
                run.metadata["current_target"] = serde_json::json!(target);
                run.metadata["current_task_name"] = serde_json::json!(label);
                run.metadata["current_cells"] = serde_json::json!(live.snapshot());
                persist_benchmark_progress(ctx, run).await?;
                append_benchmark_result_message(
                    &ctx.memory,
                    &session_id,
                    &label,
                    passed,
                    failure.as_deref(),
                )
                .await;
            }
            Some(Err(error)) => return Err(error),
            None => break,
        }
    }

    if *cancel_rx.borrow() {
        run.status = "cancelled".to_string();
        run.finished_at = Some(chrono::Utc::now());
        run.updated_at = chrono::Utc::now();
        run.metadata["cancelled"] = serde_json::json!(true);
        append_benchmark_result_message(
            &ctx.memory,
            &session_id,
            "Benchmark run cancelled",
            false,
            Some("cancelled by request"),
        )
        .await;
        let scorecard = crate::render_scorecard(run, &benchmark);
        clear_current_task(run);
        let memory = ctx.memory.as_ref();
        memory.upsert_benchmark_run(run.clone()).await?;
        memory.upsert_benchmark_scorecard(scorecard).await?;
        // Clone the repo roots out of the lock before awaiting so the
        // future stays Send (a MutexGuard is not Send across awaits).
        let roots = repo_roots
            .lock()
            .map(|roots| roots.clone())
            .unwrap_or_default();
        teardown_run_workspaces(&run.run_id, &roots).await;
        _workspace_guard.disarm();
        return Ok(());
    }

    // Every verdict was merged and persisted as its cell landed (the collect
    // arm above), so `run.task_runs` is already matrix-ordered and current.
    let mut finalized = crate::finalize_run(run.clone(), total_tasks as i64);
    // A run whose every cell was operator-cancelled measured nothing BY
    // REQUEST: it ends cancelled, not failed — the same completion vocabulary
    // a cancelled run carries. (A mixed run already lands "partial" from
    // finalize: fewer executed than expected.)
    if finalized.task_runs.is_empty() && cell_cancels > 0 {
        finalized.status = "cancelled".to_string();
    }
    // Mirror the terminal state back into the caller's run: finalize wrote
    // the terminal status into the clone only, so the supervised transition
    // in run_benchmark would otherwise read the pre-execution "running" and
    // publish Failed for every successful run (ledger F1).
    run.status = finalized.status.clone();
    run.finished_at = finalized.finished_at;
    run.updated_at = finalized.updated_at;
    clear_current_task(&mut finalized);
    append_benchmark_result_message(
        &ctx.memory,
        &session_id,
        &format!(
            "Benchmark complete — {} passed, {} failed ({:.0}%)",
            finalized.passed,
            finalized.failed,
            finalized.score * 100.0
        ),
        finalized.failed == 0,
        None,
    )
    .await;
    let scorecard = crate::render_scorecard(&finalized, &benchmark);
    let memory = ctx.memory.as_ref();
    memory.upsert_benchmark_run(finalized.clone()).await?;
    memory.upsert_benchmark_scorecard(scorecard).await?;
    // The produced code is durably captured in each cell's flight receipt
    // (tool-call args + changes_diff + base_revision), so tear the workspace
    // dir down now. Best-effort: logged on failure, never fails the run. The
    // guard is disarmed afterwards so the drop-time teardown does not re-run.
    // Clone the repo roots out of the lock before awaiting so the future
    // stays Send (a MutexGuard is not Send across awaits).
    let roots = repo_roots
        .lock()
        .map(|roots| roots.clone())
        .unwrap_or_default();
    teardown_run_workspaces(&finalized.run_id, &roots).await;
    _workspace_guard.disarm();
    Ok(())
}

/// Run a piece of per-cell harness work (verification commands) on a blocking
/// thread. A panicked or runtime-cancelled task is a **harness fault** and
/// comes back as `Error::Gateway` — never as an empty result set, which the
/// scorer would read as "verification ran and failed" and book a fake model
/// failure into every aggregate downstream (ledger F3; the changed-file
/// collection spawn is the sibling with the same contract).
async fn spawn_verification_task<T, F>(label: &str, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|join_error| Error::Gateway(format!("{label} task panicked: {join_error}")))
}

// ---------------------------------------------------------------------------
// Helpers (moved from gateway/http/benchmarks.rs — pure memory/benchmarks)
// ---------------------------------------------------------------------------

/// Tear down a run's isolated workspace dirs on a blocking thread. Safe to
/// call from any terminal-state path — idempotent and best-effort. The
/// produced code was already captured into each cell's flight receipt
/// (tool-call args, `changes_diff`, `base_revision`), so the dirs are
/// disposable once the run is finalized.
async fn teardown_run_workspaces(run_id: &str, repo_roots: &HashSet<String>) {
    let run_id = run_id.to_string();
    let repo_roots = repo_roots.iter().cloned().collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        crate::teardown_benchmark_workspaces(&run_id, &repo_roots);
    })
    .await
    .ok();
}

/// RAII guard ensuring a benchmark run's workspace dirs are torn down on
/// **every** exit path of `execute_benchmark_run` — including the `?`-returns
/// (supervisor transition failure, persist failure, changed-file panic), which
/// would otherwise leak `$TMPDIR/oxagent/benchmark-workspaces/<run_id>` and
/// leave the run stuck "running" until the reaper sweep re-queues it into its
/// own leaked dirs (every unfinished cell then fails with "Run workspace
/// already exists").
///
/// Drop is synchronous and spawns the blocking teardown on the current
/// runtime, mirroring `BenchmarkPermit::drop`. The success and cancel paths
/// call [`RunWorkspaceGuard::disarm`] *after* their explicit awaited teardown
/// (which carries the final `repo_roots` set) so the run does not pay a
/// second, redundant teardown. If the runtime is gone (shutdown unwind), the
/// dirs are left for the startup sweep — same as the pre-guard behavior.
struct RunWorkspaceGuard {
    run_id: String,
    repo_roots: Arc<std::sync::Mutex<HashSet<String>>>,
    armed: std::sync::atomic::AtomicBool,
}

impl RunWorkspaceGuard {
    fn new(run_id: String, repo_roots: Arc<std::sync::Mutex<HashSet<String>>>) -> Self {
        Self {
            run_id,
            repo_roots,
            armed: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// Opt out of the drop-time teardown after an explicit terminal-state
    /// teardown already ran.
    fn disarm(&self) {
        self.armed.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for RunWorkspaceGuard {
    fn drop(&mut self) {
        if !self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let run_id = self.run_id.clone();
        let repo_roots = self
            .repo_roots
            .lock()
            .map(|roots| roots.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                crate::teardown_benchmark_workspaces(&run_id, &repo_roots);
            });
        }
    }
}

/// Same as [`teardown_run_workspaces`] but for the crash-recovery path, where
/// the set of fixture repos is unknown. Stale worktree admin entries in fixture
/// repos are left behind (cosmetic only — git ignores gone worktrees).
async fn teardown_benchmark_workspaces_blocking(run_id: &str) {
    let run_id = run_id.to_string();
    tokio::task::spawn_blocking(move || {
        crate::teardown_benchmark_workspaces(&run_id, &[]);
    })
    .await
    .ok();
}

async fn mark_run_failed(memory: &Arc<Store>, run: &mut BenchmarkRun, error: String) {
    run.status = "failed".to_string();
    run.finished_at = Some(chrono::Utc::now());
    run.updated_at = chrono::Utc::now();
    run.metadata["error"] = serde_json::json!(error);
    clear_current_task(run);
    persist_terminal_state(memory, run, "failed").await;
}

async fn mark_run_cancelled(memory: &Arc<Store>, run: &mut BenchmarkRun) {
    run.status = "cancelled".to_string();
    run.finished_at = Some(chrono::Utc::now());
    run.updated_at = chrono::Utc::now();
    run.metadata["cancelled"] = serde_json::json!(true);
    clear_current_task(run);
    persist_terminal_state(memory, run, "cancelled").await;
}

/// What became of a terminal-state persist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalPersist {
    /// The run row and its cells are stored.
    Persisted,
    /// The definition was deleted while the run was in flight. Its delete
    /// cascaded the run row away, so there is nothing left to write and
    /// re-inserting would violate the definition FK.
    DefinitionGone,
    /// The write failed for a reason other than a deleted definition.
    Failed,
}

/// Persist a terminal run state, telling a deleted definition apart from a
/// broken write.
///
/// Deleting a benchmark definition is a normal operator action, but it deletes
/// every run of it by cascade — including the one still executing. A run whose
/// definition is deleted mid-flight reaches its terminal persist with a parent
/// that is gone: without this probe the trace is
/// `FOREIGN KEY constraint failed`, which reads to the operator as a broken
/// database next to "may appear stuck until the reaper sweep", when the delete
/// already removed the row. Probing the definition first names the real cause
/// and writes nothing.
async fn persist_terminal_state(
    memory: &Arc<Store>,
    run: &BenchmarkRun,
    verb: &str,
) -> TerminalPersist {
    match memory.benchmark_definition_exists(&run.benchmark_id).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!(
                run_id = %run.run_id,
                benchmark_id = %run.benchmark_id,
                "benchmark definition was deleted while the run was in flight; \
                 the {verb} run needs no persistence (the delete cascaded its row away)"
            );
            return TerminalPersist::DefinitionGone;
        }
        // The probe is advisory: a probe failure falls through to the write,
        // which reports its own error.
        Err(probe_error) => {
            tracing::warn!(
                run_id = %run.run_id,
                error = %probe_error,
                "could not check whether the benchmark definition still exists; attempting the persist"
            );
        }
    }
    match memory.upsert_benchmark_run(run.clone()).await {
        Ok(()) => TerminalPersist::Persisted,
        Err(persist_error) => {
            tracing::error!(
                run_id = %run.run_id,
                error = %persist_error,
                "failed to persist {verb} benchmark run; it may appear stuck until the reaper sweep"
            );
            TerminalPersist::Failed
        }
    }
}

fn prepare_benchmark_task_workspace(
    workspace_root: &std::path::Path,
    task: &BenchmarkTask,
    run_id: &str,
    target_ordinal: usize,
    task_ordinal: usize,
) -> std::result::Result<Option<PreparedWorkspace>, String> {
    // External fixtures live in a foreign harness (Pier owns the container);
    // there is no host-side fixture to resolve or copy — the external_reward
    // rule on the harness receipt is the cell's pass/fail instrument.
    if task.fixture_kind == "external" {
        return Ok(None);
    }
    // Any tool that can write to the cell workspace forces isolation: the
    // changed-file collection and artifact capture below only run for a
    // prepared cell, and an unprepared mutating cell writes into the live
    // configured workspace instead of a disposable one.
    let mutates_workspace = task.allowed_tools.iter().any(|tool| {
        tool.starts_with("workspace.") || crate::MUTATING_TOOL_NAMES.contains(&tool.as_str())
    });
    let needs_workspace = task.fixture_kind == "workspace"
        || mutates_workspace
        || !task.verification_commands.is_empty()
        || !task.command_policy.0.is_empty()
        || task
            .scoring_rules
            .get("requires_changed_file")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    if !needs_workspace {
        return Ok(None);
    }

    let runs_root = crate::benchmark_workspaces_root().join(crate::safe_component(run_id));
    // Scope cell directories by run, target, and task. Each target/task has its
    // own copy or detached worktree, so concurrent models can never write into
    // a shared fixture or another run's checkout.
    let workspace_id = format!("run-{run_id}-target-{target_ordinal}-task-{task_ordinal}");
    if task.fixture_kind == "inline" {
        // An inline task carries no fixture content, so its cell starts empty —
        // never as a copy of the live configured workspace, whose leftover
        // files would be measured as this cell's output.
        return crate::workspace_isolation::prepare_empty_workspace(&runs_root, &workspace_id)
            .map(Some);
    }
    let source = match crate::resolve_fixture_root(
        workspace_root,
        &task.fixture_kind,
        task.fixture_ref.as_deref(),
    ) {
        Ok(source) => source,
        Err(error) => {
            // The configured workspace does not have the fixture. When the
            // task's fixture_ref names a built-in scaffold, materialize it
            // into this run's own area and run from there: a suite must not
            // die because the operator points the app at another repo. The
            // configured workspace is never written by this path.
            let reference = task.fixture_ref.as_deref().unwrap_or_default();
            let Some(kind) = crate::scaffold_kind_for(Some(reference)) else {
                return Err(error);
            };
            let scaffold_base = runs_root.join("scaffolds");
            crate::materialize_fixture(kind, None, &scaffold_base).map_err(|failure| {
                format!("failed to materialize the '{kind}' fixture scaffold: {failure}")
            })?;
            let source = scaffold_base.join(reference);
            if !source.is_dir() {
                return Err(format!(
                    "the '{kind}' fixture scaffold has no '{reference}' fixture"
                ));
            }
            source.to_string_lossy().into_owned()
        }
    };
    crate::prepare_workspace(&source, &workspace_id, &runs_root, &task.fixture_kind).map(Some)
}

async fn append_benchmark_result_message(
    memory: &Arc<Store>,
    session_id: &str,
    task_label: &str,
    passed: bool,
    failure_reason: Option<&str>,
) {
    let content = match failure_reason {
        Some(reason) => format!("{} — failed: {}", task_label, reason),
        None => format!(
            "{} — {}",
            task_label,
            if passed { "passed" } else { "failed" }
        ),
    };
    let memory = memory.as_ref();
    memory
        .append_message(
            &session_id.to_string(),
            Message {
                reasoning_ms: None,
                id: None,
                role: MessageRole::System,
                content,
                timestamp: chrono::Utc::now(),
                tool_calls: None,
                tool_results: None,
                attachments: Vec::new(),
                tool_call_id: None,
                reasoning_content: None,
                model: None,
                held: false,
                origin: None,
            },
        )
        .await;
}

fn benchmark_prompt(task: &BenchmarkTask, ordinal: usize, total: usize) -> String {
    format!(
        "[Benchmark task {}/{}: {}]\n\n{}\n\nAllowed tools for this benchmark task: {}.\nDo not use any tool outside that list.",
        ordinal,
        total,
        task.name,
        task.prompt,
        if task.allowed_tools.is_empty() {
            "none".to_string()
        } else {
            task.allowed_tools.join(", ")
        }
    )
}

fn task_timeout_duration(task: &BenchmarkTask) -> Duration {
    Duration::from_secs(task.timeout_seconds.unwrap_or(300).max(1) as u64)
}

async fn persist_benchmark_progress(
    ctx: &BenchmarkRunContext<'_>,
    run: &mut BenchmarkRun,
) -> Result<()> {
    crate::update_run_progress(run);
    ctx.memory.upsert_benchmark_run(run.clone()).await?;
    Ok(())
}

/// Null out the "currently running task" metadata once a run reaches a
/// terminal state, so live progress UIs don't show a phantom in-flight task.
pub fn clear_current_task(run: &mut BenchmarkRun) {
    run.metadata["current_task_index"] = serde_json::Value::Null;
    run.metadata["current_task_id"] = serde_json::Value::Null;
    run.metadata["current_target"] = serde_json::Value::Null;
    run.metadata["current_task_name"] = serde_json::Value::Null;
    run.metadata["current_cells"] = serde_json::Value::Null;
}

/// Snapshot of a run's progress for lifecycle events. Drives the live CLI
/// watch view and the desktop queue card without polling.
pub fn run_progress_payload(run: &BenchmarkRun) -> serde_json::Value {
    let task_count = run
        .metadata
        .get("task_count")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let scored = run.task_runs.len() as u64;
    serde_json::json!({
        "run_id": run.run_id,
        "benchmark_id": run.benchmark_id,
        "status": run.status,
        "passed": run.passed,
        "failed": run.failed,
        "score": run.score,
        "scored": scored,
        "task_count": task_count,
        "current_task_index": run.metadata.get("current_task_index").cloned().unwrap_or(serde_json::Value::Null),
        "current_task_id": run.metadata.get("current_task_id").cloned().unwrap_or(serde_json::Value::Null),
        "current_task_name": run.metadata.get("current_task_name").cloned().unwrap_or(serde_json::Value::Null),
        "current_target": run.metadata.get("current_target").cloned().unwrap_or(serde_json::Value::Null),
        // The cells in flight. `current_task_*` above answers "what is it doing"
        // for the single-cell case the rest of the surface assumes; this list is
        // the honest answer when the run fans out.
        "current_cells": run.metadata.get("current_cells").cloned().unwrap_or(serde_json::Value::Null),
        "cell_concurrency": run.metadata.get("cell_concurrency").cloned().unwrap_or(serde_json::Value::Null),
        "started_at": run.started_at,
        "updated_at": run.updated_at,
        "task_runs": run.task_runs,
    })
}

/// Score a cell the harness could not execute (workspace prep failed). Returns
/// the row rather than pushing it, so a cell never borrows the run it belongs
/// to — the driver owns every mutation of `run.task_runs`.
fn score_failed_task(
    run_id: &str,
    task: &BenchmarkTask,
    target: &str,
    error: String,
    failure_category: &str,
    agent_facts: &AgentFacts,
) -> BenchmarkTaskRun {
    let mut scored = crate::score_receipt(
        run_id,
        task,
        target,
        None,
        None,
        Some(error),
        Some(failure_category),
        &[],
    );
    fill_agent_facts(&mut scored, agent_facts);
    scored
}

fn fill_agent_facts(task_run: &mut BenchmarkTaskRun, facts: &AgentFacts) {
    let Some(selected) = task_run.selected_agent.as_deref() else {
        return;
    };
    if let Some((model, provider_type)) = facts.get(selected) {
        if task_run.model.is_none() {
            task_run.model = Some(model.clone());
        }
        task_run.provider_type = Some(provider_type.clone());
        return;
    }
    // Fallback: if the selected agent isn't in the facts map (e.g. it was
    // removed from the registry after run start), try matching by the
    // target_agent name. This closes the silent-None-model gap where a cell
    // would end up with model=NULL and be silently dropped from analytics.
    if task_run.model.is_none() {
        if let Some((model, _)) = facts.get(task_run.target_agent.as_str()) {
            task_run.model = Some(model.clone());
        }
    }
}

/// Sweep for runs stuck in "running"/"queued" that haven't been updated in
/// 5+ minutes (nothing is executing them — the gateway likely crashed or a
/// lease was reaped). Re-queue them so the benchmark worker picks them back
/// up and resumes unfinished task cells. Called by list/analytics handlers to
/// keep the UI honest.
///
/// 5 minutes is well above the lease TTL (60s) and heartbeat interval (20s):
/// if a run hasn't touched `updated_at` in that window, the process that was
/// executing it is gone. A truly dead run (no gateway running) simply stays
/// `queued` harmlessly until a gateway starts.
pub async fn recover_abandoned_runs(memory: &Arc<Store>) -> Result<()> {
    // A run is "abandoned" when it hasn't updated in this long while nominally
    // running/queued. The wall-clock cutoff is a *secondary* signal: the
    // authoritative liveness check below is the lease. The runner stamps
    // `updated_at` once per task, and a single task can run up to its own
    // `timeout_seconds` (the bundled Long-Horizon task allows 900s), so the
    // cutoff must clear the longest task timeout plus margin — 15 minutes.
    // The Ctrl-C handler cancels in-process runs immediately; this sweep
    // is the SIGKILL/laptop-closed backstop, called eagerly on CLI run start
    // and lazily on analytics/list paths.
    let cutoff = Utc::now() - ChronoDuration::minutes(15);
    let mut running = memory
        .list_benchmark_runs(BenchmarkRunQuery {
            status: Some("running".to_string()),
            limit: 500,
            ..Default::default()
        })
        .await?;
    let queued = memory
        .list_benchmark_runs(BenchmarkRunQuery {
            status: Some("queued".to_string()),
            limit: 500,
            ..Default::default()
        })
        .await?;
    running.extend(queued);

    // Lease-liveness is the authoritative "is this run actually alive" check.
    // A live lease means the owning process is heartbeating every 20s — the
    // run is healthy no matter how stale `updated_at` looks. Only runs with
    // no live lease AND a stale `updated_at` are candidates: those are the
    // crashed/abandoned ones. This closes the CRITICAL-002 misfire where the
    // flagship 900s task (3x the old 5-minute cutoff) was reaped mid-cell by
    // any analytics/list refresh.
    let live_lease_run_ids: HashSet<String> = memory
        .list_live_benchmark_lease_run_ids(&Utc::now().to_rfc3339())
        .await?
        .into_iter()
        .collect();
    let abandoned = running
        .into_iter()
        .filter(|run| run.updated_at < cutoff)
        .filter(|run| !live_lease_run_ids.contains(&run.run_id))
        .collect::<Vec<_>>();
    if abandoned.is_empty() {
        return Ok(());
    }

    let now = Utc::now();
    let memory = memory.as_ref();
    for mut run in abandoned {
        run.status = "queued".to_string();
        run.metadata["requeued_after_abandon"] = serde_json::json!(now.to_rfc3339());
        clear_current_task(&mut run);
        run.updated_at = now;
        if let Err(error) = memory.release_benchmark_lease(&run.run_id).await {
            tracing::warn!(%error, run_id = %run.run_id, "failed to release lease during abandon recovery; lease will expire at TTL");
        }
        let run_id = run.run_id.clone();
        memory.upsert_benchmark_run(run).await?;
        // Tear down any workspace dirs this run created before it died.
        // Without this, the re-queued run hits `prepare_workspace`'s "Run
        // workspace already exists" guard and fails workspace prep on every
        // unfinished cell — the same cleanup the startup sweep performs.
        teardown_benchmark_workspaces_blocking(&run_id).await;
    }
    Ok(())
}

/// Sweep for ALL runs in "running"/"queued" (no cutoff) — called once at
/// startup to clean up after a crash/restart. Returns the count of recovered
/// runs so the caller can log it.
///
/// Runs are **re-queued**, not failed: a run interrupted by a restart keeps
/// its completed task cells and is picked back up by the benchmark worker,
/// which resumes only the unfinished tasks. Any stale lease row is released so
/// the re-queued run can immediately re-acquire a slot.
///
/// Runs with a **live lease** belong to another live process (the every-20s
/// heartbeat) and are skipped entirely — this sweep recovers crashed-process
/// orphans, it never steals in-flight work. The guard matters because this
/// runs on every CLI start and gateway boot: without it, a second process's
/// startup releases the owner's healthy lease, and the owner's next
/// heartbeat finds no row and cancels a mid-cell run it was winning.
pub async fn recover_orphaned_runs_on_startup(memory: &Arc<Store>) -> Result<usize> {
    let mut in_flight = memory
        .list_benchmark_runs(BenchmarkRunQuery {
            status: Some("running".to_string()),
            limit: 500,
            ..Default::default()
        })
        .await?;
    in_flight.extend(
        memory
            .list_benchmark_runs(BenchmarkRunQuery {
                status: Some("queued".to_string()),
                limit: 500,
                ..Default::default()
            })
            .await?,
    );

    // Captured BEFORE the live-lease listing: any lease acquired after this
    // instant was claimed by a live worker while the sweep walked the queue,
    // so the conditioned release below must leave it (and its run) alone.
    let sweep_started_at = Utc::now().to_rfc3339();

    // A live lease means another process owns this run right now — skip it
    // (the same authoritative signal `recover_abandoned_runs` filters on).
    let live_lease_run_ids: HashSet<String> = memory
        .list_live_benchmark_lease_run_ids(&Utc::now().to_rfc3339())
        .await?
        .into_iter()
        .collect();
    in_flight.retain(|run| !live_lease_run_ids.contains(&run.run_id));

    if in_flight.is_empty() {
        return Ok(0);
    }

    let now = Utc::now();
    let memory = memory.as_ref();
    let mut requeued = 0usize;
    for mut run in in_flight {
        // Drop any lease this run held so it doesn't block the concurrency
        // ceiling while waiting to be re-acquired — but only a lease acquired
        // BEFORE the sweep began. One claimed after belongs to a worker that
        // picked the run up mid-sweep; releasing it would cancel that run
        // mid-cell (the TOCTOU the unconditional release left open).
        let released = memory
            .release_stale_benchmark_lease(&run.run_id, &sweep_started_at)
            .await;
        if let Err(error) = &released {
            tracing::warn!(%error, run_id = %run.run_id, "failed to release lease during restart recovery; lease will expire at TTL");
        }
        if !released.unwrap_or(false) {
            let live = memory
                .list_live_benchmark_lease_run_ids(&Utc::now().to_rfc3339())
                .await?;
            if live.iter().any(|id| id == &run.run_id) {
                // A live worker re-owns this run. Leave the run row, the
                // lease, and its workspace untouched.
                continue;
            }
        }
        // Re-queue: the worker will resume unfinished task cells. Clear the
        // in-flight cursor so the UI doesn't show a phantom task while the run
        // waits for a slot.
        run.status = "queued".to_string();
        run.metadata["resumed_after_restart"] = serde_json::json!(now.to_rfc3339());
        clear_current_task(&mut run);
        run.updated_at = now;
        let run_id = run.run_id.clone();
        memory.upsert_benchmark_run(run).await?;
        // Clear any workspace dirs this run created before the crash. Without
        // this, the resumed run hits `prepare_workspace`'s "Run workspace
        // already exists" guard and fails workspace prep on every unfinished
        // cell. repo_roots are unknown here (orphan case), so worktree admin
        // entries in fixture repos are left for a later prune — cosmetic only.
        teardown_benchmark_workspaces_blocking(&run_id).await;
        requeued += 1;
    }
    Ok(requeued)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod artifact_capture_e2e;

#[cfg(test)]
mod render_check_e2e;

#[cfg(test)]
mod sample_isolation_e2e;

#[cfg(test)]
mod project_e2e;
