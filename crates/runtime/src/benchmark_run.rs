//! Benchmark run orchestration shared by the gateway and CLI.
//!
//! [`AgentPoolInvoker`] is the single concrete bridge from the
//! `benchmarks::BenchmarkAgentInvoker` trait to `agent::AgentPool`, shared
//! by both surfaces. [`seed_queued_run`],
//! [`agent_facts`], [`resolve_targets`], and [`execute_run`] are the setup +
//! launch helpers both surfaces need to start a run.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use agent::AgentPool;
use benchmarks::{AgentFacts, BenchmarkRunContext, BenchmarkScheduler};
use config::PierBenchmarkConfig;
use memory::{BenchmarkDefinition, BenchmarkRun, Memory, Store};
use shared::error::Result;
use shared::types::wire_temperature;
use tools::ConsultBroker;

use crate::pier_benchmark::PierInvoker;

/// Bridge from the generic [`benchmarks::BenchmarkAgentInvoker`] trait to the
/// concrete [`agent::AgentPool`]. Both the gateway and the CLI construct one
/// of these.
///
/// `generation_id` is the immutable runtime generation this run belongs to —
/// it lands in every cell's `RunBindings` so benchmark cells carry the same
/// harness identity as chat-mode turns.
pub struct AgentPoolInvoker {
    agents: Arc<AgentPool>,
    generation_id: u64,
    /// Optional generation harness surface for tasks that opt in via
    /// `harness_features`. `None` (the default for any caller that doesn't
    /// thread them) keeps every cell measurement-isolated — the historical
    /// behavior.
    harness: Option<HarnessSurface>,
}

/// The generation-level brokers a harness-ability benchmark task can opt into
/// (`harness_features` on the task). All optional: a generation with `swarm`
/// disabled or no configured big brain simply yields `None` for that feature,
/// and the task's `expected_tools` gate then fails the cell honestly ("tool
/// was never called") instead of pretending the harness existed.
#[derive(Clone)]
pub struct HarnessSurface {
    pub swarm: Option<Arc<crate::facade::SwarmFactory>>,
    pub consult: Option<Arc<dyn ConsultBroker>>,
    /// Live-router probe broker — the `"router_probe"` harness feature. Wraps
    /// the generation's engine + roster so a cell can route messages through
    /// the production router and grade its decisions.
    pub router_probe: Option<Arc<dyn shared::brain_router::RouterProbeBroker>>,
}

impl AgentPoolInvoker {
    pub fn new(
        agents: Arc<AgentPool>,
        generation_id: u64,
        harness: Option<HarnessSurface>,
    ) -> Self {
        Self {
            agents,
            generation_id,
            harness,
        }
    }
}

/// Deterministic, sorted worker roster for benchmark swarm cells.
///
/// `SwarmFactory::small_brain_agents()` is a `HashSet` whose iteration order
/// varies per process (RandomState), and the orchestrator round-robins
/// children over the roster — an unsorted pass made the child→specialist
/// Mapping nondeterministic across runs (sweep finding: the same
/// cell flipped pass→fail when the roster order/contents changed with the
/// pool). Sorting makes the mapping deterministic for a given pool.
pub fn sorted_worker_roster(small_brains: &std::collections::HashSet<String>) -> Vec<String> {
    let mut roster: Vec<String> = small_brains.iter().cloned().collect();
    roster.sort();
    roster
}

/// Stamp the sorted swarm worker roster into a run's metadata so verdicts
/// are attributable to the roster that produced them (a pool change that
/// flips a cell is visible in the run instead of being unexplained).
pub fn stamp_pinned_swarm_workers(
    metadata: &mut serde_json::Value,
    small_brains: &std::collections::HashSet<String>,
) {
    metadata["pinned_swarm_workers"] = serde_json::json!(sorted_worker_roster(small_brains));
}

#[async_trait::async_trait]
impl benchmarks::BenchmarkAgentInvoker for AgentPoolInvoker {
    async fn process_benchmark_message(
        &self,
        session_id: String,
        user_message: &str,
        _task_ref: Option<&str>,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        allowed_tools: &[String],
        allowed_skills: &[String],
        additional_write_roots: &[String],
        harness_features: &[String],
        hermetic_instructions: bool,
        command_policy: &shared::command_policy::CommandPolicy,
        network_policy: shared::command_policy::NetworkPolicy,
        temperature_override: Option<f32>,
        max_iterations: Option<i64>,
        turn_text_char_cap: Option<usize>,
        // Ignored: a pool target's provider profile owns its reasoning pin —
        // the run-level override exists for the pier harness's agent kwargs.
        _reasoning_effort_override: Option<&str>,
        builtin_tool_names: &[&'static str],
        attachments: &[shared::types::MessageAttachment],
        allow_tools_on_image_turns: bool,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> shared::error::Result<(Option<String>, shared::types::AgentResponse)> {
        // Build the same run bindings the chat path uses — the cell runs
        // through the identical harness (mid-turn cancellation, runtime
        // extensions). Benchmark cells carry no Consult/Swarm brokers by
        // default: a benchmark measures the target model in isolation, and a
        // small-brain cell reaching up to a big brain would contaminate the
        // score. A task that opts in via `harness_features` (the harness-
        // abilities suite) gets the corresponding broker wired in — that is
        // the construct being measured. `benchmark` is the query broker for
        // chat pivots, not a benchmark-run extension, so it stays unset here.
        let harness = self.harness.clone();
        let wants_swarm = harness_features.iter().any(|feature| feature == "swarm");
        let swarm = if wants_swarm {
            harness
                .as_ref()
                .and_then(|h| h.swarm.clone())
                .and_then(|factory| {
                    // Benchmark swarm runs are operatorless: no pause, no
                    // approval prompts — children run under the task's command
                    // policy with `unattended` approval (bounded by the policy
                    // in every mode).
                    //
                    // The worker roster is sorted (see `sorted_worker_roster`):
                    // a `HashSet` iteration-order pass made the child→specialist
                    // Mapping nondeterministic across runs (sweep
                    // finding). The roster is still the ambient pool
                    // (documented in the task description); the sorted order +
                    // `pinned_swarm_workers` stamp make it deterministic and
                    // auditable.
                    let worker_profiles = sorted_worker_roster(&factory.small_brain_agents());
                    let context = shared::swarm::SwarmRunContext {
                        child_channel: true,
                        swarm_run_id: session_id.clone(),
                        worker_count: factory.default_workers(),
                        approval_policy: "unattended".to_string(),
                        worker_profiles,
                        parent_session_id: session_id.clone(),
                        started_at: chrono::Utc::now(),
                        cancel_token: Some(cancellation.clone()),
                        // Benchmark harness swarms stay sandboxed — the
                        // full-access override is a launch-request concept.
                        child_sandbox_mode: None,
                        apply_policy: "manual".to_string(),
                        worker_reasoning: Default::default(),
                        direct_writes: false,
                        full_access_children: false,
                        // Scored cells stay hermetic: a benchmark's children
                        // never inherit a network grant, whatever the machine's
                        // config says.
                        parent_network: shared::command_policy::NetworkPolicy::default(),
                        parent_max_turns: None,
                    };
                    factory.for_run(context)
                })
        } else {
            None
        };
        let consult = if harness_features.iter().any(|feature| feature == "consult") {
            harness.as_ref().and_then(|h| h.consult.clone())
        } else {
            None
        };
        let router_probe = if harness_features
            .iter()
            .any(|feature| feature == "router_probe")
        {
            harness.as_ref().and_then(|h| h.router_probe.clone())
        } else {
            None
        };
        let bindings = agent::RunBindings {
            run_id: session_id.clone(),
            generation_id: self.generation_id,
            cancellation,
            // Benchmark cells carry no pause signal: the Command Center
            // surfaces benchmark runs with Cancel only (pausing a cell mid-eval
            // would skew the measured trajectory).
            pause: None,
            approval_broker: None,
            swarm,
            consult,
            router_probe,
            benchmark: None,
            benchmark_control: None,
            wave_channel: None,
            approved_command_prefixes: Vec::new(),
            approval_policy_override: None,
            sandbox_read_only: false,
        };
        self.agents
            .process_benchmark_message(
                session_id,
                user_message,
                channel,
                user_id,
                requested,
                allowed_tools,
                allowed_skills,
                additional_write_roots,
                hermetic_instructions,
                command_policy,
                network_policy,
                temperature_override,
                max_iterations,
                turn_text_char_cap,
                builtin_tool_names,
                attachments,
                allow_tools_on_image_turns,
                Some(bindings),
            )
            .await
    }
}

/// Resolve the targets for a run. An empty list means "the default agent"
/// (mirrors the gateway's `AUTO_AGENT_ID` fallback). Unknown agent ids are
/// rejected up front so the user gets a clear error rather than a run that
/// fails task-by-task.
pub async fn resolve_targets(
    agents: &AgentPool,
    requested: &[String],
    external_targets: &[String],
) -> anyhow::Result<Vec<String>> {
    if requested.is_empty() {
        return Ok(vec![agent::AUTO_AGENT_ID.to_string()]);
    }
    // Use the cache-only snapshot: validation here only needs the set of
    // configured agent ids, not live health. `statuses()` would force a
    // health_check() against every provider — including the ones this run
    // will never target — and for cloud providers that means a keychain
    // unlock prompt per keyring entry.
    let known = agents.statuses_snapshot().await;
    let known_ids: HashSet<&str> = known.iter().map(|status| status.id.as_str()).collect();
    for id in requested {
        if id == agent::AUTO_AGENT_ID || external_targets.iter().any(|target| target == id) {
            continue;
        }
        if !known_ids.contains(id.as_str()) {
            anyhow::bail!(
                "Unknown agent '{id}'. Configured agents: {}{}",
                known
                    .iter()
                    .map(|status| status.id.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
                if external_targets.is_empty() {
                    String::new()
                } else {
                    format!("; external targets: {}", external_targets.join(", "))
                }
            );
        }
    }
    Ok(requested.to_vec())
}

/// Resolve a benchmark run identifier that may be either a full run id or a
/// short prefix (the 8-char form the `runs` list displays). Returns the full
/// id, or an error naming the configured agents/runs when nothing matches or
/// the prefix is ambiguous.
///
/// Exact matches always win, even if other runs happen to share the prefix —
/// so a full id is never reported ambiguous. Used by the CLI commands that
/// take a run id (`scorecard`, `cancel`, `label`, `delete-run`, `rerun`) so
/// users can copy the short prefix straight off the list.
///
/// Prefix matching scans the most recent 500 runs (the store's list cap).
/// Exact ids resolve regardless of age; only prefix convenience is bounded.
pub async fn resolve_run_id(memory: &Arc<Store>, requested: &str) -> anyhow::Result<String> {
    let requested = requested.trim();
    if requested.is_empty() {
        anyhow::bail!("Run id is required");
    }

    // Fast path: an exact id resolves without scanning every run.
    if memory.get_benchmark_run(requested).await?.is_some() {
        return Ok(requested.to_string());
    }

    // Prefix match against every stored run. Sorted newest-first to match the
    // `runs` list order the user is reading from.
    let runs = memory
        .list_benchmark_runs(memory::BenchmarkRunQuery {
            limit: usize::MAX,
            ..Default::default()
        })
        .await?;

    let matches: Vec<&str> = runs
        .iter()
        .filter(|run| run.run_id.starts_with(requested))
        .map(|run| run.run_id.as_str())
        .collect();
    match matches.as_slice() {
        [] => anyhow::bail!(
            "Benchmark run '{requested}' not found. List runs with: oxagent benchmark runs"
        ),
        [one] => Ok((*one).to_string()),
        many => anyhow::bail!(
            "Run id '{requested}' is ambiguous; matches {}",
            many.iter().take(8).copied().collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Build the `(model, provider_type)` facts map the runner uses to populate
/// per-task-run model/provider columns without itself depending on `agent`.
pub async fn agent_facts(agents: &AgentPool) -> AgentFacts {
    // Static model/provider metadata only — no need to probe provider health
    // (and doing so would trigger keychain reads for every cloud provider).
    agents
        .statuses_snapshot()
        .await
        .into_iter()
        .map(|status| {
            (
                status.id,
                (
                    status.model,
                    serde_json::to_value(status.provider_type)
                        .ok()
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_else(|| "unknown".to_string()),
                ),
            )
        })
        .collect::<HashMap<_, _>>()
}

/// Build a queued run record for a fresh benchmark execution. Seeds the same
/// metadata keys the live-progress UI reads (`task_count`, `current_task_*`,
/// `targets`, optional `temperature`, optional `cell_concurrency`), plus
/// version-lock metadata:
/// `definition_version` and `definition_snapshot` so the run uses the benchmark
/// definition as it existed at queue time, not at execution time.
#[allow(clippy::too_many_arguments)]
pub fn seed_queued_run(
    benchmark: &BenchmarkDefinition,
    targets: Vec<String>,
    temperature: Option<f32>,
    samples: Option<u32>,
    max_turns: Option<u32>,
    reasoning_effort: Option<&str>,
    cell_concurrency: Option<u32>,
    default_samples: u32,
) -> Result<BenchmarkRun> {
    let mut run = benchmarks::new_run(&benchmark.benchmark_id, targets.clone());
    run.status = "queued".to_string();
    // F-04: stamp the definition version the run will execute, so a rerun can
    // refuse to re-execute against a changed definition.
    run.definition_version = Some(benchmark.version);
    let total_task_slots = benchmark.tasks.len() * targets.len();
    run.metadata["task_count"] = serde_json::json!(total_task_slots);
    run.metadata["total_task_slots"] = serde_json::json!(total_task_slots);
    run.metadata["current_task_index"] = serde_json::json!(0);
    run.metadata["current_task_id"] = serde_json::Value::Null;
    run.metadata["current_target"] = serde_json::Value::Null;
    run.metadata["targets"] = serde_json::json!(targets);
    // Version-lock: snapshot the definition so a queued run uses exactly the
    // tasks that existed at queue time. Without this, editing the suite between
    // queue and execution silently changes what's measured.
    run.metadata["definition_version"] = serde_json::json!(benchmark.version);
    // Version-lock: snapshot the definition so a queued run uses exactly the
    // tasks that existed at queue time. If this fails (should be unreachable for
    // a validated definition), propagate rather than silently falling back to
    // the live table — a null snapshot would let an edit between queue and
    // execution change what's measured, defeating the version-lock.
    let snapshot = serde_json::to_value(benchmark).map_err(|error| {
        shared::error::Error::Gateway(format!(
            "failed to serialize benchmark definition snapshot: {error}"
        ))
    })?;
    run.metadata["definition_snapshot"] = snapshot;
    // Reasoning: stamped only when the operator pinned it at launch — pier
    // cells read it back to override their target's configured pin (the
    // runner passes it per cell); pool cells ignore it. Single-source bound
    // (the samples ceiling's pattern): every caller shares this check, so an
    // unknown level fails the queue loudly instead of shipping a pin no
    // provider would recognize.
    if let Some(effort) = reasoning_effort {
        if shared::types::ReasoningEffort::parse(effort).is_none() {
            return Err(shared::error::Error::Gateway(format!(
                "reasoning_effort '{effort}' is not one of \
                 off|minimal|low|medium|high|max"
            )));
        }
        run.metadata["reasoning_effort"] = serde_json::json!(effort);
    }
    // Temperature: the benchmark default is greedy decoding (0.0) — the
    // field-standard setting for reproducible evaluation (LiveCodeBench 0.2,
    // BigCodeBench greedy). Without an explicit value, an unset
    // temperature would silently fall through to the selected profile's
    // *interactive* temperature (0.7–1.0), which is a sampling-noise source:
    // the calibration cohort measured a 21% verdict-flip rate between runs of
    // the same model at temp 1.0. Stamping the effective value also fixes the
    // scorecard showing "Temperature —" while the run actually sampled.
    let effective_temperature = temperature.unwrap_or(0.0);
    // Round at the write: the launch request carries f32, and
    // `json!(0.7f32)` would store the f64 expansion
    // (0.699999988079071) — visible in the queued run's metadata before
    // the runner rewrites it (the runner's own write rounds too).
    run.metadata["temperature"] =
        serde_json::json!(wire_temperature(f64::from(effective_temperature)));
    // Executions per cell default to the configured `[gateway.runtime]
    // benchmark_default_samples` (3 — the samples-3 measurement standard);
    // an explicit per-run `samples` always wins. Set `metadata["samples"]`
    // above one to opt into maj@k sampling; the runner falls back to the
    // crate const only for legacy rows with no metadata. An explicit
    // `samples` is bounded by the same ceiling the config clamps its default
    // to — it multiplies executions per cell, so an unbounded value queues
    // unbounded provider spend (ledger F17). The gateway handler rejects
    // this earlier with a 400; this is the single-source bound every other
    // caller shares.
    let sample_count = match samples.unwrap_or(default_samples) {
        0 => {
            return Err(shared::error::Error::Gateway(
                "samples must be at least 1".to_string(),
            ))
        }
        n if n > config::GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES => {
            return Err(shared::error::Error::Gateway(format!(
                "samples {} exceeds the maximum of {} (maj@k beyond that wastes spend \
                 without tightening the CI)",
                n,
                config::GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES
            )))
        }
        n => n,
    };
    run.metadata["samples"] = serde_json::json!(sample_count);
    // Cell fan-out: a launch-time override outranks the definition's own
    // default, and the winner is stamped so the run keeps the width it was
    // queued with. Neither present stamps nothing — an unstamped run inherits
    // `[gateway.runtime] benchmark_cell_concurrency` live at launch, so moving
    // the machine-wide knob still reaches a run queued before it moved. The
    // stamped value is bounded here (single source, the `samples` pattern):
    // fan-out multiplies CPU and provider contention, and the ceiling is the
    // same one the config clamps to.
    let effective_cell_concurrency = cell_concurrency.or_else(|| {
        benchmark
            .cell_concurrency
            .map(|value| u32::try_from(value).unwrap_or(0))
    });
    if let Some(width) = effective_cell_concurrency {
        if width == 0 {
            return Err(shared::error::Error::Gateway(
                "cell_concurrency must be at least 1 (1 runs the cells one at a time)".to_string(),
            ));
        }
        if width as usize > config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY {
            return Err(shared::error::Error::Gateway(format!(
                "cell_concurrency {width} exceeds the maximum of {}",
                config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY
            )));
        }
        run.metadata["cell_concurrency"] = serde_json::json!(width);
    }
    // Max turns: stored only when explicitly provided. `None` means "use the
    // per-task default" (2 turns for reasoning, 4 for coding in OxMark-14),
    // so the runner falls back to each task's own `max_iterations`.
    if let Some(n) = max_turns {
        run.metadata["max_turns"] = serde_json::json!(n);
    }
    Ok(run)
}

/// Maximum length of a benchmark-run label, in `char`s. Enforced by
/// [`label_run`] so the rule is identical whether the label is set from the
/// gateway (`PATCH /api/v1/benchmark-runs/:id`) or the CLI
/// (`oxagent benchmark label`).
pub const BENCHMARK_RUN_LABEL_MAX: usize = 200;

/// Set (or clear) a benchmark run's label. The single source of truth for the
/// normalization both surfaces share: trim, treat
/// empty/whitespace as "clear" (`None`), and enforce
/// [`BENCHMARK_RUN_LABEL_MAX`]. Returns the updated run, or `None` if no run
/// matches `run_id`.
pub async fn label_run(
    memory: &Memory,
    run_id: &str,
    label: Option<&str>,
) -> shared::error::Result<Option<BenchmarkRun>> {
    let mut run = match memory.get_benchmark_run(run_id).await? {
        Some(run) => run,
        None => return Ok(None),
    };
    let normalized = label.map(str::trim);
    let label = match normalized {
        None | Some("") => None,
        Some(value) => {
            if value.chars().count() > BENCHMARK_RUN_LABEL_MAX {
                return Err(shared::error::Error::Gateway(format!(
                    "label must be at most {BENCHMARK_RUN_LABEL_MAX} characters"
                )));
            }
            Some(value.to_string())
        }
    };
    run.label = label;
    run.updated_at = chrono::Utc::now();
    memory.upsert_benchmark_run(run.clone()).await?;
    Ok(Some(run))
}

/// Cancel a benchmark run. Rejects runs already in a terminal state
/// (complete/partial/failed/cancelled) so cancellation is idempotent only
/// across in-flight runs. Returns the updated run, `Ok(None)` if no run
/// matches `run_id`, or an `Err` if the run was already terminal.
pub async fn cancel_run(
    memory: &Memory,
    run_id: &str,
) -> shared::error::Result<Option<BenchmarkRun>> {
    let mut run = match memory.get_benchmark_run(run_id).await? {
        Some(run) => run,
        None => return Ok(None),
    };
    if benchmarks::is_terminal(&run.status) {
        return Err(shared::error::Error::Gateway(format!(
            "run '{}' is already terminal ({})",
            run.run_id, run.status
        )));
    }
    run.status = "cancelled".to_string();
    run.finished_at = Some(chrono::Utc::now());
    run.updated_at = chrono::Utc::now();
    memory.upsert_benchmark_run(run.clone()).await?;
    Ok(Some(run))
}

/// Re-open one cell of a terminal benchmark run by dropping that cell and
/// requeueing the run.
///
/// The point is the operator's "the provider was down for that one model"
/// case: a cell that died of an infrastructure fault is not a measurement of
/// the model, and re-running the whole matrix to recover one column is both
/// expensive and a different sample. The runner's resume path already skips
/// every `(task_id, target_agent)` present in `benchmark_task_runs`, so a
/// requeued run executes exactly the cells that are missing — and a run with
/// one cell removed has exactly one to execute.
///
/// What this writes, and why each piece:
/// - the cell row (the skip list),
/// - the cell's sessions (their ids are deterministic, so leaving them would
///   hand the fresh attempt the failed one's transcript as context),
/// - the run's stored scorecard (derived from the cells that just changed),
/// - any lease left on the run (a terminal run's lease is stale; the drain
///   worker refuses to claim a run whose slot is still held),
/// - the run's status back to `queued`, which is what makes the drain worker
///   pick it up. `finalize_run` recomputes `passed`/`failed`/`score` from the
///   cells when the run lands again, so those need no reset here.
///
/// Refusals are deliberate and named: a run the worker still owns (queued or
/// running) would collide with a second concurrent claim, and a cell that is
/// not a failed measurement — passed, still live, or awaiting a human review
/// verdict — is not retryable at all. Returns `Ok(None)` when no run matches.
pub async fn retry_cell(
    memory: &Memory,
    run_id: &str,
    task_run_id: &str,
) -> shared::error::Result<Option<BenchmarkRun>> {
    let Some(mut run) = memory.get_benchmark_run(run_id).await? else {
        return Ok(None);
    };
    if !benchmarks::is_terminal(&run.status) {
        return Err(shared::error::Error::Gateway(format!(
            "run '{}' is still {} — retry a cell once the run has finished (cancel it first)",
            run.run_id, run.status
        )));
    }
    let cell = run
        .task_runs
        .iter()
        .find(|cell| cell.task_run_id == task_run_id)
        .ok_or_else(|| {
            shared::error::Error::Benchmark(format!(
                "run '{}' has no cell '{}'",
                run.run_id, task_run_id
            ))
        })?
        .clone();
    if !is_retryable_cell(&cell) {
        return Err(shared::error::Error::Gateway(format!(
            "cell '{}' is {} — only a failed or cancelled cell can be retried",
            cell.task_run_id, cell.status
        )));
    }
    let benchmark = memory
        .get_benchmark(&run.benchmark_id)
        .await?
        .ok_or_else(|| {
            shared::error::Error::Benchmark(format!(
                "benchmark '{}' for run '{}' is gone; its cells cannot be re-executed",
                run.benchmark_id, run.run_id
            ))
        })?;
    // The cell session's address is (target ordinal in the run's target list,
    // task ordinal in the definition) — the runner builds the same id.
    let target_ordinal = run
        .target_agents
        .iter()
        .position(|target| target == &cell.target_agent);
    let task_ordinal = benchmark
        .tasks
        .iter()
        .position(|task| task.task_id == cell.task_id);
    if memory
        .delete_benchmark_cell(&run.run_id, &cell.task_run_id)
        .await?
        == 0
    {
        return Err(shared::error::Error::Benchmark(format!(
            "cell '{}' vanished from run '{}' before it could be retried",
            cell.task_run_id, run.run_id
        )));
    }
    if let (Some(target_ordinal), Some(task_ordinal)) = (target_ordinal, task_ordinal) {
        memory
            .delete_benchmark_cell_sessions(&run.run_id, target_ordinal, task_ordinal)
            .await?;
    }
    memory.delete_benchmark_scorecard(&run.run_id).await?;
    memory.release_benchmark_lease(&run.run_id).await?;
    run.task_runs.retain(|cell| cell.task_run_id != task_run_id);
    run.status = "queued".to_string();
    run.finished_at = None;
    run.updated_at = chrono::Utc::now();
    memory.upsert_benchmark_run(run.clone()).await?;
    Ok(Some(run))
}

/// Whether one cell may be re-executed by [`retry_cell`]. The cell vocabularies
/// are explicit here: `failed` and `cancelled` are attempts that produced no
/// verdict, while `passed`/`completed` are measurements (a `completed` cell is
/// the human-review case — it ran to the end and is waiting for a person, not a
/// retry), and `queued`/`running` belong to a live worker.
fn is_retryable_cell(cell: &memory::BenchmarkTaskRun) -> bool {
    matches!(cell.status.as_str(), "failed" | "cancelled")
}

/// Wrap the in-process pool invoker with the external-target dispatcher.
/// `pier:<name>` targets route to the Pier invoker when configured; every
/// other target — and every run with no pier targets at all — behaves exactly
/// as it did before external execution existed.
fn build_invoker(
    pool: AgentPoolInvoker,
    pier: Option<PierBenchmarkConfig>,
    store: Arc<Store>,
) -> DispatchingInvoker {
    DispatchingInvoker {
        pool,
        pier: pier
            .filter(|config| config.enabled)
            .map(|config| PierInvoker::new(config, store)),
    }
}

/// Target-keyed invoker dispatcher: `pier:<name>` → [`PierInvoker`], anything
/// else → [`AgentPoolInvoker`].
pub struct DispatchingInvoker {
    pool: AgentPoolInvoker,
    pier: Option<PierInvoker>,
}

#[async_trait::async_trait]
impl benchmarks::BenchmarkAgentInvoker for DispatchingInvoker {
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
        command_policy: &shared::command_policy::CommandPolicy,
        network_policy: shared::command_policy::NetworkPolicy,
        temperature_override: Option<f32>,
        max_iterations: Option<i64>,
        turn_text_char_cap: Option<usize>,
        reasoning_effort_override: Option<&str>,
        builtin_tool_names: &[&'static str],
        attachments: &[shared::types::MessageAttachment],
        allow_tools_on_image_turns: bool,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> shared::error::Result<(Option<String>, shared::types::AgentResponse)> {
        if requested.is_some_and(|id| id.starts_with("pier:")) {
            let pier = self.pier.as_ref().ok_or_else(|| {
                shared::error::Error::Gateway(format!(
                    "target {:?} is a pier target but [benchmark.pier] is not \
                     enabled (or the section was removed after the run was queued)",
                    requested
                ))
            })?;
            pier.process_benchmark_message(
                session_id,
                user_message,
                task_ref,
                channel,
                user_id,
                requested,
                allowed_tools,
                allowed_skills,
                additional_write_roots,
                harness_features,
                hermetic_instructions,
                command_policy,
                network_policy,
                temperature_override,
                max_iterations,
                turn_text_char_cap,
                reasoning_effort_override,
                builtin_tool_names,
                attachments,
                allow_tools_on_image_turns,
                cancellation,
            )
            .await
        } else {
            self.pool
                .process_benchmark_message(
                    session_id,
                    user_message,
                    task_ref,
                    channel,
                    user_id,
                    requested,
                    allowed_tools,
                    allowed_skills,
                    additional_write_roots,
                    harness_features,
                    hermetic_instructions,
                    command_policy,
                    network_policy,
                    temperature_override,
                    max_iterations,
                    turn_text_char_cap,
                    reasoning_effort_override,
                    builtin_tool_names,
                    attachments,
                    allow_tools_on_image_turns,
                    cancellation,
                )
                .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_run(
    memory: Arc<Store>,
    scheduler: BenchmarkScheduler,
    agents: Arc<AgentPool>,
    workspace_root: PathBuf,
    benchmark: BenchmarkDefinition,
    run: BenchmarkRun,
    targets: Vec<String>,
    temperature: Option<f32>,
    supervisor: Option<Arc<dyn shared::supervisor::RunSupervisor>>,
    generation_id: u64,
    harness: Option<HarnessSurface>,
    pier: Option<PierBenchmarkConfig>,
) -> anyhow::Result<()> {
    let invoker = build_invoker(
        AgentPoolInvoker::new(Arc::clone(&agents), generation_id, harness),
        pier,
        Arc::clone(&memory),
    );
    let facts = agent_facts(&agents).await;
    // Pin the model map at run start (same as the runtime queue-worker path).
    let pinned: serde_json::Value = serde_json::to_value(
        facts
            .iter()
            .map(|(id, (model, ptype))| {
                (
                    id.clone(),
                    serde_json::json!({"model": model, "provider_type": ptype}),
                )
            })
            .collect::<serde_json::Map<_, _>>(),
    )
    .unwrap_or(serde_json::Value::Null);
    let mut run = run;
    run.metadata["pinned_models"] = pinned;
    let ctx = BenchmarkRunContext {
        memory,
        scheduler,
        invoker: &invoker,
        supervisor,
        generation_id,
        workspace_root,
        artifacts_root: config::platform_config_dir().ok().map(|dir| {
            if let Some(legacy) = benchmarks::artifacts::migrate_legacy_root(&dir) {
                tracing::warn!(
                    legacy = %legacy.display(),
                    "benchmark artifacts are still inside the masked config dir"
                );
            }
            benchmarks::artifacts::artifacts_root(&dir)
        }),
        pricing: pool_pricing(&agents),
        cell_concurrency: resolve_cell_concurrency(&run, &agents),
    };
    benchmarks::run_benchmark(&ctx, benchmark, run, targets, temperature, facts)
        .await
        .map_err(anyhow::Error::from)
}

// ── Queue-drain worker ──────────────────────────────────────────────────────
//
// The gateway is the persistent orchestrator process. It runs a background
// loop that drains `queued` runs and executes them through the shared runner.
// The worker *logic* lives here (pure DB + agent + benchmarks, no transport
// state); the gateway only spawns the loop.
//
// This keeps the harness/orchestration boundary crisp: the agent loop is
// reached only through `AgentPoolInvoker` (the seam), and the worker is just a
// scheduler that decides *which* run to start next — never how a task runs.

/// Load a queued run and its benchmark definition from the DB, ready to
/// execute. Returns `Ok(None)` if the run (or its benchmark) has vanished —
/// the worker treats that as "nothing to do" rather than an error.
///
/// If the run's metadata carries a `definition_snapshot` (version-locked at
/// queue time by `seed_queued_run`), the snapshot is used instead of the live
/// `benchmarks` table. This ensures a queued run always tests the definition
/// that existed when it was queued, even if the suite is edited before
/// execution. Runs queued before this feature (no snapshot) fall back to the
/// live table.
async fn load_queued_run(
    memory: &Arc<Store>,
    run_id: &str,
) -> anyhow::Result<Option<(BenchmarkDefinition, BenchmarkRun)>> {
    let run = match memory.get_benchmark_run(run_id).await? {
        Some(run) => run,
        None => return Ok(None),
    };
    // Only queued runs are the worker's responsibility; a run that flipped to
    // running/terminal between listing and launch is owned by someone else.
    if run.status != "queued" {
        return Ok(None);
    }
    // Prefer the version-locked definition snapshot if present.
    let benchmark = if let Some(snapshot) = run.metadata.get("definition_snapshot") {
        match serde_json::from_value::<BenchmarkDefinition>(snapshot.clone()) {
            Ok(def) => def,
            Err(error) => {
                tracing::warn!(
                    run_id,
                    benchmark_id = %run.benchmark_id,
                    %error,
                    "definition_snapshot failed to deserialize; falling back to live table"
                );
                match memory.get_benchmark(&run.benchmark_id).await? {
                    Some(b) => b,
                    None => {
                        tracing::warn!(
                            run_id,
                            benchmark_id = %run.benchmark_id,
                            "queued run has no benchmark definition"
                        );
                        return Ok(None);
                    }
                }
            }
        }
    } else {
        match memory.get_benchmark(&run.benchmark_id).await? {
            Some(b) => b,
            None => {
                tracing::warn!(
                    run_id,
                    benchmark_id = %run.benchmark_id,
                    "queued run has no benchmark definition"
                );
                return Ok(None);
            }
        }
    };
    Ok(Some((benchmark, run)))
}

/// Execute one queued run end-to-end. This is the unit of work the worker
/// spawns per run, and what the HTTP create path spawns for a freshly queued
/// run. The run is loaded from the DB (so the worker can resume a re-queued
/// run with its prior `task_runs` intact) and the runner skips any task cell
/// already completed.
///
/// Pure orchestration: no transport state, no HTTP.
#[allow(clippy::too_many_arguments)]
pub async fn launch_run_task(
    memory: Arc<Store>,
    scheduler: BenchmarkScheduler,
    agents: Arc<AgentPool>,
    workspace_root: PathBuf,
    run_id: String,
    supervisor: Option<Arc<dyn shared::supervisor::RunSupervisor>>,
    generation_id: u64,
    harness: Option<HarnessSurface>,
    pier: Option<PierBenchmarkConfig>,
) {
    let loaded = match load_queued_run(&memory, &run_id).await {
        Ok(loaded) => loaded,
        Err(error) => {
            tracing::error!(%error, run_id, "failed to load queued benchmark run");
            return;
        }
    };
    let Some((benchmark, mut run)) = loaded else {
        // Run vanished or is no longer queued — nothing to do.
        return;
    };
    let run_id = run.run_id.clone();
    let targets = run.target_agents.clone();
    let temperature = run
        .metadata
        .get("temperature")
        .and_then(|value| value.as_f64())
        .map(|value| value as f32);
    let facts = agent_facts(&agents).await;
    // Pin the sorted swarm worker roster for any harness swarm cell in this
    // run, so verdicts are attributable to the roster that produced them
    // (the pool change that flipped a cell pass→fail in the sweep
    // shows up in the metadata instead of being an unexplained flip).
    if let Some(swarm) = harness.as_ref().and_then(|h| h.swarm.clone()) {
        stamp_pinned_swarm_workers(&mut run.metadata, &swarm.small_brain_agents());
    }
    let invoker = build_invoker(
        AgentPoolInvoker::new(Arc::clone(&agents), generation_id, harness),
        pier,
        Arc::clone(&memory),
    );
    // Pin the resolved {agent_id → (model, provider_type)} map at run start so
    // analytics never depends on the agent registry later. If a provider's model
    // string is reconfigured mid-run, cells still attribute to the model that was
    // active when the run started.
    let pinned: serde_json::Value = serde_json::to_value(
        facts
            .iter()
            .map(|(id, (model, ptype))| {
                (
                    id.clone(),
                    serde_json::json!({"model": model, "provider_type": ptype}),
                )
            })
            .collect::<serde_json::Map<_, _>>(),
    )
    .unwrap_or(serde_json::Value::Null);
    run.metadata["pinned_models"] = pinned.clone();

    let ctx = BenchmarkRunContext {
        memory: Arc::clone(&memory),
        scheduler,
        invoker: &invoker,
        supervisor,
        generation_id,
        workspace_root,
        artifacts_root: config::platform_config_dir().ok().map(|dir| {
            if let Some(legacy) = benchmarks::artifacts::migrate_legacy_root(&dir) {
                tracing::warn!(
                    legacy = %legacy.display(),
                    "benchmark artifacts are still inside the masked config dir"
                );
            }
            benchmarks::artifacts::artifacts_root(&dir)
        }),
        pricing: pool_pricing(&agents),
        cell_concurrency: resolve_cell_concurrency(&run, &agents),
    };
    if let Err(error) =
        benchmarks::run_benchmark(&ctx, benchmark, run, targets, temperature, facts).await
    {
        tracing::error!(%error, run_id, "benchmark run execution failed");
    }
}

/// Bind a cell-efficiency pricing resolver to the pool's config snapshot
/// (`[cost]` override → shared catalog → None). The benchmarks crate cannot
/// name the config crate, so the binding happens here — both queue paths
/// already hold the pool. An empty pool yields no pricing; cells then freeze
/// NULL cost, which surfaces render as "unknown".
fn pool_pricing(agents: &AgentPool) -> benchmarks::PricingResolver {
    match agents.shared_config() {
        Some(config) => Arc::new(move |model: &str| config.cost.resolve(model)),
        None => Arc::new(|_: &str| None),
    }
}

/// Resolve one run's cell fan-out.
///
/// Precedence: the width the run itself carries (`metadata["cell_concurrency"]`,
/// stamped at seed from a launch override or the definition's own default) →
/// the operator's `[gateway.runtime] benchmark_cell_concurrency` → 1. The last
/// step is deliberate: a process that cannot read the operator's setting must
/// not surprise them with parallelism, because fan-out moves the wall-clock
/// metrics a scorecard reports.
fn resolve_cell_concurrency(run: &BenchmarkRun, agents: &AgentPool) -> usize {
    // The stamped width is the run's own answer: a launch-time override, else
    // the definition's default, both bounded at seed time.
    if let Some(stamped) = run
        .metadata
        .get("cell_concurrency")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value >= 1)
    {
        return stamped.min(config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY);
    }
    agents
        .shared_config()
        .map(|config| {
            config
                .gateway
                .runtime
                .effective()
                .benchmark_cell_concurrency
        })
        .unwrap_or(1)
}

/// One pass of the benchmark worker: list every `queued` run and, for any not
/// already in `in_flight`, spawn `launch_run_task` on the current runtime.
/// Returns the number of runs newly launched this tick.
///
/// Concurrency is bounded by the `BenchmarkScheduler`/lease table: even if
/// many runs are spawned here, each blocks in `scheduler.acquire()` until a
/// slot frees. The `in_flight` set is the *in-process* dedupe guard so a fast
/// poll loop doesn't spawn two tasks for the same run before the first
/// promotes it to `running`; entries are cleared once the spawned task exits.
///
/// Reconciliation is lazy and cheap: abandoned runs are swept to `queued` by
/// `benchmarks::recover_abandoned_runs` (called on list/analytics paths), so
/// the worker just drains whatever is currently `queued`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn drain_queued_runs(
    memory: Arc<Store>,
    scheduler: BenchmarkScheduler,
    agents: Arc<AgentPool>,
    workspace_root: PathBuf,
    in_flight: Arc<tokio::sync::Mutex<HashSet<String>>>,
    supervisor: Option<Arc<dyn shared::supervisor::RunSupervisor>>,
    generation_id: u64,
    harness: Option<HarnessSurface>,
    pier: Option<PierBenchmarkConfig>,
) -> usize {
    let queued = match memory
        .list_benchmark_runs(memory::BenchmarkRunQuery {
            status: Some("queued".to_string()),
            limit: 500,
            ..Default::default()
        })
        .await
    {
        Ok(runs) => runs,
        Err(error) => {
            tracing::warn!(%error, "benchmark worker: listing queued runs failed");
            return 0;
        }
    };

    let mut launched = 0;
    for run in queued {
        let run_id = run.run_id.clone();
        // In-process dedupe: skip runs this worker already launched.
        {
            let mut guard = in_flight.lock().await;
            if guard.contains(&run_id) {
                continue;
            }
            guard.insert(run_id.clone());
        }

        let memory = Arc::clone(&memory);
        let scheduler = scheduler.clone();
        let agents = Arc::clone(&agents);
        let workspace_root = workspace_root.clone();
        let in_flight = Arc::clone(&in_flight);
        let supervisor = supervisor.clone();
        let harness = harness.clone();
        let pier = pier.clone();
        let rid = run_id.clone();
        tokio::spawn(async move {
            launch_run_task(
                memory,
                scheduler,
                agents,
                workspace_root,
                run_id,
                supervisor,
                generation_id,
                harness,
                pier,
            )
            .await;
            // Clear the dedupe entry once execution finishes so a re-queued
            // run (e.g. after a second abandon) can be picked up again.
            in_flight.lock().await.remove(&rid);
        });
        launched += 1;
    }
    launched
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory::Memory;

    /// A fresh persistent `Memory` backed by a temp SQLite file, with the
    /// schema initialized (mirrors how the gateway/CLI build a live store).
    /// The `TempDir` is returned alongside the store and MUST be held for the
    /// test's lifetime: the r2d2 pool re-opens connections by path, so a
    /// dropped directory lets SQLite recreate an empty `memory.db` — schema
    /// gone, "no such table" failures that flake with machine load.
    async fn fresh_memory() -> (Memory, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let memory = Memory::load_persistent(dir.path().join("memory.db"))
            .await
            .expect("load_persistent");
        (memory, dir)
    }

    /// Insert a benchmark definition + a queued run for it, returning the
    /// run id. The definition must exist first to satisfy the
    /// `benchmark_runs.benchmark_id` foreign key.
    async fn seed_run(memory: &Memory) -> String {
        let benchmark = benchmarks::default_benchmark();
        memory.upsert_benchmark(benchmark.clone()).await.unwrap();
        let run = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        let run_id = run.run_id.clone();
        memory.upsert_benchmark_run(run).await.unwrap();
        run_id
    }

    #[test]
    fn seed_rejects_samples_outside_the_measurement_window() {
        // F17: an explicit `samples` multiplies executions per cell, so an
        // unbounded value queues unbounded provider spend — it is bounded by
        // the same [1, 8] ceiling the config clamps its default to.
        let benchmark = benchmarks::default_benchmark();
        assert!(
            seed_queued_run(
                &benchmark,
                vec!["local".to_string()],
                None,
                Some(0),
                None,
                None,
                None,
                3
            )
            .is_err(),
            "samples=0 is meaningless (maj@k needs at least one execution)"
        );
        let error = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            Some(9),
            None,
            None,
            None,
            3,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("maximum of 8"),
            "the error names the ceiling: {error}"
        );
        let at_cap = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            Some(8),
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(at_cap.metadata["samples"], 8);
    }

    #[test]
    fn seed_rejects_unknown_reasoning_efforts() {
        // The pier harness carries the pin to the container's provider
        // config verbatim — an unrecognized level would either fail the
        // adapter parse or, worse, silently disable reasoning. The queue
        // rejects it at the single-source bound every caller shares.
        let benchmark = benchmarks::default_benchmark();
        let error = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            Some("ultra"),
            None,
            3,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("not one of"),
            "the error names the valid levels: {error}"
        );
    }

    #[tokio::test]
    async fn label_run_trims_and_stores_value() {
        let (memory, _dir) = fresh_memory().await;
        let run_id = seed_run(&memory).await;

        let updated = label_run(&memory, &run_id, Some("  weekly  "))
            .await
            .unwrap()
            .expect("run was just seeded");
        assert_eq!(updated.label.as_deref(), Some("weekly"));

        let reloaded = memory.get_benchmark_run(&run_id).await.unwrap().unwrap();
        assert_eq!(reloaded.label.as_deref(), Some("weekly"));
    }

    #[test]
    fn seed_queued_run_defaults_to_configured_sample_count() {
        let run = seed_queued_run(
            &benchmarks::default_benchmark(),
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["samples"].as_u64(), Some(3));
    }

    #[test]
    fn seed_stamps_cell_concurrency_override_then_definition_default() {
        let benchmark = benchmarks::default_benchmark();
        // An explicit launch override wins and is stamped on the run.
        let run = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            Some(3),
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["cell_concurrency"], serde_json::json!(3));

        // The definition's own default supplies the width when the launch
        // names none, and an override still outranks it.
        let mut with_default = benchmarks::default_benchmark();
        with_default.cell_concurrency = Some(2);
        let run = seed_queued_run(
            &with_default,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            Some(4),
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["cell_concurrency"], serde_json::json!(4));
        let run = seed_queued_run(
            &with_default,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["cell_concurrency"], serde_json::json!(2));

        // Neither present stamps nothing: the run inherits the configured
        // width live at launch, so moving the machine-wide knob still reaches
        // a run queued before it moved.
        let run = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert!(run.metadata.get("cell_concurrency").is_none());
    }

    #[test]
    fn seed_rejects_cell_concurrency_outside_the_fan_out_window() {
        let benchmark = benchmarks::default_benchmark();
        let error = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            Some(0),
            3,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("at least 1"),
            "0 is not a width: {error}"
        );
        let over = shared::api::MAX_BENCHMARK_CELL_CONCURRENCY as u32 + 1;
        let error = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            Some(over),
            3,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("exceeds the maximum"),
            "the ceiling is the configured default's ceiling: {error}"
        );
        // A stored definition carrying an out-of-range value is bounded at the
        // same seam, so a definition saved by a path with no validation still
        // cannot queue an impossible width.
        let mut bad = benchmarks::default_benchmark();
        bad.cell_concurrency = Some(0);
        assert!(seed_queued_run(
            &bad,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3
        )
        .is_err());
    }

    #[test]
    fn swarm_worker_roster_is_sorted_and_deterministic() {
        // HashSet iteration order varies per process; the roster must not
        // (the orchestrator round-robins children over it, so an unsorted
        // pass made the child→specialist mapping nondeterministic across
        // Runs — the sweep finding).
        use std::collections::HashSet;
        let mut a = HashSet::new();
        a.insert("qwen_small".to_string());
        a.insert("glm_small".to_string());
        a.insert("or_small_grug".to_string());
        let roster_a = sorted_worker_roster(&a);
        assert_eq!(roster_a, vec!["glm_small", "or_small_grug", "qwen_small"]);
        // Insertion order must not matter — the roster is a pure function of
        // the pool contents.
        let mut b = HashSet::new();
        b.insert("or_small_grug".to_string());
        b.insert("qwen_small".to_string());
        b.insert("glm_small".to_string());
        assert_eq!(sorted_worker_roster(&b), roster_a);
    }

    #[test]
    fn stamp_pinned_swarm_workers_writes_the_sorted_roster() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        set.insert("qwen_small".to_string());
        set.insert("glm_small".to_string());
        set.insert("or_small_grug".to_string());
        let mut metadata = serde_json::json!({});
        stamp_pinned_swarm_workers(&mut metadata, &set);
        assert_eq!(
            metadata["pinned_swarm_workers"],
            serde_json::json!(["glm_small", "or_small_grug", "qwen_small"])
        );
    }

    #[test]
    fn seed_queued_run_stores_max_turns_when_provided() {
        let benchmark = benchmarks::default_benchmark();
        // When provided, max_turns is stamped into metadata.
        let run = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            Some(8),
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["max_turns"].as_u64(), Some(8));
        // When omitted, the key is absent so the runner falls back to the
        // per-task default.
        let run = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert!(run.metadata.get("max_turns").is_none());
    }

    #[test]
    fn seed_queued_run_stores_sample_count_when_provided() {
        let benchmark = benchmarks::default_benchmark();
        // Multi-sample runs (maj@k) stamp the per-cell execution count.
        let run = seed_queued_run(
            &benchmark,
            vec!["local".to_string()],
            None,
            Some(3),
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["samples"].as_u64(), Some(3));
    }

    #[test]
    fn seed_queued_run_rounds_temperature_at_the_write() {
        // The launch request carries f32; json!(0.7f32) would store the f64
        // expansion (0.699999988079071) in the queued run's metadata before
        // the runner rewrites it. The seed must store the clean value.
        let run = seed_queued_run(
            &benchmarks::default_benchmark(),
            vec!["local".to_string()],
            Some(0.7),
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["temperature"].as_f64(), Some(0.7));
        assert_eq!(run.metadata["temperature"].to_string(), "0.7");
    }

    #[test]
    fn seed_queued_run_defaults_to_greedy_temperature() {
        // The benchmark default is greedy decoding (0.0) — the field-standard
        // reproducibility setting. Without an explicit temperature, an unset
        // value would fall through to the selected profile's *interactive*
        // temperature (0.7–1.0), a sampling-noise source (the calibration
        // cohort measured a 21% verdict-flip rate at temp 1.0). The effective
        // value is stamped so the scorecard records what actually ran.
        let run = seed_queued_run(
            &benchmarks::default_benchmark(),
            vec!["local".to_string()],
            None,
            None,
            None,
            None,
            None,
            3,
        )
        .unwrap();
        assert_eq!(run.metadata["temperature"].as_f64(), Some(0.0));
        assert_eq!(run.metadata["temperature"].to_string(), "0.0");
    }

    #[tokio::test]
    async fn label_run_treats_blank_as_clear() {
        let (memory, _dir) = fresh_memory().await;
        let run_id = seed_run(&memory).await;
        // Set a prior label, then clear it with a blank value.
        label_run(&memory, &run_id, Some("prior"))
            .await
            .unwrap()
            .expect("run exists");

        let updated = label_run(&memory, &run_id, Some("   "))
            .await
            .unwrap()
            .expect("run exists");
        assert!(updated.label.is_none());
    }

    #[tokio::test]
    async fn label_run_rejects_over_limit() {
        let (memory, _dir) = fresh_memory().await;
        let run_id = seed_run(&memory).await;

        let too_long = "x".repeat(BENCHMARK_RUN_LABEL_MAX + 1);
        let err = label_run(&memory, &run_id, Some(&too_long))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("at most"));
    }

    #[tokio::test]
    async fn label_run_returns_none_for_missing_run() {
        let (memory, _dir) = fresh_memory().await;
        let result = label_run(&memory, "no-such-run", Some("x")).await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn cancel_run_flips_inflight_status() {
        let (memory, _dir) = fresh_memory().await;
        let run_id = seed_run(&memory).await;

        let updated = cancel_run(&memory, &run_id)
            .await
            .unwrap()
            .expect("run exists");
        assert_eq!(updated.status, "cancelled");
        assert!(updated.finished_at.is_some());
    }

    #[tokio::test]
    async fn cancel_run_rejects_terminal_status() {
        let (memory, _dir) = fresh_memory().await;
        let run_id = seed_run(&memory).await;
        // Move the run to a terminal state, then attempt to cancel.
        cancel_run(&memory, &run_id).await.unwrap();
        let err = cancel_run(&memory, &run_id).await.unwrap_err();
        assert!(err.to_string().contains("already terminal"));
    }

    #[tokio::test]
    async fn cancel_run_returns_none_for_missing_run() {
        let (memory, _dir) = fresh_memory().await;
        let result = cancel_run(&memory, "no-such-run").await.unwrap();
        assert!(result.is_none());
    }

    /// One cell row addressed as `run:task:target`, in whatever status the test
    /// needs. `task_id` must be a real task of the seeded definition — the
    /// `benchmark_task_runs.task_id` FK forbids anything else.
    fn cell(run_id: &str, task_id: &str, target: &str, status: &str) -> memory::BenchmarkTaskRun {
        let now = chrono::Utc::now();
        let passed = status == "passed";
        memory::BenchmarkTaskRun {
            task_run_id: format!("{run_id}:{task_id}:{target}"),
            run_id: run_id.to_string(),
            task_id: task_id.to_string(),
            target_agent: target.to_string(),
            requested_agent: None,
            selected_agent: None,
            model: Some("local-model".to_string()),
            provider_type: Some("local".to_string()),
            receipt_id: None,
            status: status.to_string(),
            score: if passed { 1.0 } else { 0.0 },
            passed,
            duration_ms: Some(1_000),
            tool_call_count: 0,
            disallowed_tool_attempt_count: 0,
            verification_count: 0,
            verification_failed_count: 0,
            changed_file_count: 0,
            failure_reason: (!passed).then(|| "All configured providers failed".to_string()),
            failure_category: (!passed).then(|| "error".to_string()),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,
            scoring_details: serde_json::json!({}),
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Store a run in `status` carrying exactly `cells`.
    async fn seed_run_with_cells(
        memory: &Memory,
        run_id: &str,
        status: &str,
        cells: Vec<memory::BenchmarkTaskRun>,
    ) {
        let mut run = memory
            .get_benchmark_run(run_id)
            .await
            .unwrap()
            .expect("seeded run exists");
        run.status = status.to_string();
        run.finished_at = benchmarks::is_terminal(status).then(chrono::Utc::now);
        run.task_runs = cells;
        memory.upsert_benchmark_run(run).await.unwrap();
    }

    #[tokio::test]
    async fn retry_cell_drops_the_cell_and_requeues_the_run() {
        // The verb is "drop the row and queue the run again": the runner's
        // resume path skips cells still in `benchmark_task_runs`, so an absent
        // row is precisely the cell it will execute.
        let (memory, _dir) = fresh_memory().await;
        let benchmark = benchmarks::default_benchmark();
        let kept = benchmark.tasks[0].task_id.clone();
        let retried = benchmark.tasks[1].task_id.clone();
        let run_id = seed_run(&memory).await;
        let kept_cell = cell(&run_id, &kept, "local", "passed");
        let retried_cell = cell(&run_id, &retried, "local", "failed");
        let (kept_id, retried_id) = (
            kept_cell.task_run_id.clone(),
            retried_cell.task_run_id.clone(),
        );
        seed_run_with_cells(&memory, &run_id, "partial", vec![kept_cell, retried_cell]).await;

        let requeued = retry_cell(&memory, &run_id, &retried_id)
            .await
            .unwrap()
            .expect("run exists");

        assert_eq!(requeued.status, "queued");
        assert!(requeued.finished_at.is_none());
        assert_eq!(requeued.task_runs.len(), 1);
        assert_eq!(requeued.task_runs[0].task_run_id, kept_id);

        let stored = memory.get_benchmark_run(&run_id).await.unwrap().unwrap();
        assert_eq!(stored.status, "queued");
        assert!(
            stored.task_runs.iter().all(|c| c.task_run_id != retried_id),
            "the retried cell must leave the table or the resume path keeps skipping it"
        );
    }

    #[tokio::test]
    async fn retry_cell_discards_the_failed_attempts_sessions() {
        // A cell's session id is deterministic (`benchmark-task:<run>:<target
        // ordinal>:<task ordinal>`), so leaving it behind would open the retried
        // cell on the failed attempt's transcript instead of a clean task.
        let (memory, _dir) = fresh_memory().await;
        let benchmark = benchmarks::default_benchmark();
        let retried = benchmark.tasks[1].task_id.clone();
        let run_id = seed_run(&memory).await;
        let session_id = format!("benchmark-task:{run_id}:0:1");
        memory
            .create_session(session_id.clone(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let retried_cell = cell(&run_id, &retried, "local", "failed");
        let retried_id = retried_cell.task_run_id.clone();
        seed_run_with_cells(&memory, &run_id, "partial", vec![retried_cell]).await;

        retry_cell(&memory, &run_id, &retried_id).await.unwrap();

        assert!(
            memory.get_session_metadata(&session_id).await.is_none(),
            "the failed attempt's session must go with the cell"
        );
    }

    #[tokio::test]
    async fn retry_cell_drops_the_derived_scorecard_and_stale_lease() {
        // The scorecard describes the cells that just changed, and a terminal
        // run's lease is stale — the drain worker will not claim a run whose
        // concurrency slot is still held.
        let (memory, _dir) = fresh_memory().await;
        let benchmark = benchmarks::default_benchmark();
        let retried = benchmark.tasks[0].task_id.clone();
        let run_id = seed_run(&memory).await;
        let retried_cell = cell(&run_id, &retried, "local", "failed");
        let retried_id = retried_cell.task_run_id.clone();
        seed_run_with_cells(&memory, &run_id, "partial", vec![retried_cell]).await;
        let now = chrono::Utc::now();
        memory
            .upsert_benchmark_scorecard(memory::BenchmarkScorecard {
                scorecard_id: format!("{run_id}:markdown"),
                run_id: run_id.clone(),
                format: "markdown".to_string(),
                content: "# stale".to_string(),
                summary_json: serde_json::json!({}),
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        memory
            .claim_benchmark_lease(
                &run_id,
                &now.to_rfc3339(),
                &(now + chrono::Duration::minutes(5)).to_rfc3339(),
                4,
            )
            .await
            .unwrap();

        retry_cell(&memory, &run_id, &retried_id).await.unwrap();

        assert!(memory
            .get_benchmark_scorecard(&run_id, "markdown")
            .await
            .unwrap()
            .is_none());
        let live = memory
            .list_live_benchmark_lease_run_ids(&(now + chrono::Duration::minutes(1)).to_rfc3339())
            .await
            .unwrap();
        assert!(!live.contains(&run_id), "the stale lease must be released");
    }

    #[tokio::test]
    async fn retry_cell_refuses_a_run_the_worker_still_owns() {
        let (memory, _dir) = fresh_memory().await;
        let benchmark = benchmarks::default_benchmark();
        let retried = benchmark.tasks[0].task_id.clone();
        let run_id = seed_run(&memory).await;
        let retried_cell = cell(&run_id, &retried, "local", "failed");
        let retried_id = retried_cell.task_run_id.clone();
        seed_run_with_cells(&memory, &run_id, "running", vec![retried_cell]).await;

        let err = retry_cell(&memory, &run_id, &retried_id).await.unwrap_err();
        assert!(err.to_string().contains("still running"));
    }

    #[tokio::test]
    async fn retry_cell_refuses_a_cell_that_is_not_a_failed_attempt() {
        // `passed` is a verdict and `completed` is a cell waiting for a human
        // review verdict — neither is an infrastructure fault to recover from.
        let (memory, _dir) = fresh_memory().await;
        let benchmark = benchmarks::default_benchmark();
        let passed = benchmark.tasks[0].task_id.clone();
        let awaiting_review = benchmark.tasks[1].task_id.clone();
        let run_id = seed_run(&memory).await;
        let passed_cell = cell(&run_id, &passed, "local", "passed");
        let review_cell = cell(&run_id, &awaiting_review, "local", "completed");
        let (passed_id, review_id) = (
            passed_cell.task_run_id.clone(),
            review_cell.task_run_id.clone(),
        );
        seed_run_with_cells(&memory, &run_id, "complete", vec![passed_cell, review_cell]).await;

        for cell_id in [passed_id, review_id] {
            let err = retry_cell(&memory, &run_id, &cell_id).await.unwrap_err();
            assert!(
                err.to_string().contains("only a failed or cancelled cell"),
                "unexpected refusal: {err}"
            );
        }
    }

    #[tokio::test]
    async fn retry_cell_reports_an_unknown_cell() {
        let (memory, _dir) = fresh_memory().await;
        let run_id = seed_run(&memory).await;
        seed_run_with_cells(&memory, &run_id, "partial", Vec::new()).await;

        let err = retry_cell(&memory, &run_id, "no-such-cell")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("has no cell"));
    }

    #[tokio::test]
    async fn retry_cell_returns_none_for_missing_run() {
        let (memory, _dir) = fresh_memory().await;
        let result = retry_cell(&memory, "no-such-run", "no-such-cell")
            .await
            .unwrap();
        assert!(result.is_none());
    }
}
