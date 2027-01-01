//! `benchmark_control` / `benchmark_inspect` — the tool pair an agent calls to
//! drive the benchmark lifecycle conversationally: create a benchmark from a
//! template or scaffold, queue a run against target agents, poll it to
//! completion, read the scorecard, and cancel or label runs.
//!
//! Both tools read `ctx.benchmark_control` and return a clear error when it is
//! `None` (the operator disabled `[benchmark_control]`, or no store/pool is
//! wired). The broker impl lives in `crates/runtime` and delegates to the same
//! `BenchmarkService` the gateway's `/api/v1/benchmarks*` routes and the
//! `oxagent benchmark` CLI call — so the chat surface, the REST surface, and the
//! CLI can never drift on create/run/score logic.
//!
//! The pair splits along the mutation boundary the runner enforces:
//! - [`BenchmarkControlTool`] mutates (create / create_fixture / run / cancel /
//!   delete / label) → `is_mutation() = true`, serial, approval-gated under
//!   `prompt`, excluded from plan mode and the phase gate. A run spends API
//!   credits and spawns subprocesses, so it earns the same gate as
//!   `workspace_patch`.
//! - [`BenchmarkInspectTool`] is read-only (list / get / scorecard / targets /
//!   authoring) → `concurrency() = ToolConcurrency::Parallel`, allowed in plan
//!   mode.

use async_trait::async_trait;
use serde::Deserialize;
use shared::error::{Error, Result};
use shared::types::ToolResult;

use crate::{BenchmarkControlBroker, Tool, ToolContext, ToolSchema};

/// Create-intent. Exactly one of `template`, `definition`, or `scaffold`. The
/// broker resolves the intent to a [`memory::BenchmarkDefinition`] (template
/// lookup / scaffold build happen in the `benchmarks` crate, which `tools`
/// does not depend on), validates it, and upserts.
///
/// Lives here (not in `shared::api`) because it references
/// [`memory::BenchmarkDefinition`], and `shared` is the bottom layer with no
/// `memory` dependency — the same reason the gateway keeps its create request
/// DTO local to the handler.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkCreateRequest {
    /// Template id from the built-in benchmark catalog.
    /// Mutually exclusive with `definition` and `scaffold`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// A full benchmark definition to upsert (create or replace by id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<memory::BenchmarkDefinition>,
    /// Scaffold spec to build a custom benchmark from human-described steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scaffold: Option<BenchmarkScaffoldSpec>,
    /// Create the suite under a different id — a fork: the same tasks, the
    /// suite's own identity, its task ids namespaced to the new id. A stored
    /// definition is immutable once runs exist, so this is how the current
    /// template is measured *beside* a suite's history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_id: Option<String>,
}

/// Custom-benchmark scaffold: an id, a name, and the ordered steps. Each step
/// becomes one task (the `benchmarks::benchmark_from_steps` authoring path).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkScaffoldSpec {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub steps: Vec<String>,
}

/// A target the model can name in a run (a configured provider profile), plus
/// `auto`. Populated from the live `AgentPool` snapshot. `base_url` rides
/// along so a model can see when a profile labeled `cloud` actually points at
/// a loopback endpoint (the mislabel that once made a model assume every
/// probe run cost credits).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkTargetInfo {
    pub id: String,
    pub model: String,
    pub provider_type: String,
    pub base_url: String,
    /// `"big"` / `"small"` — the profile's role.
    pub role: String,
}

/// A materialized fixture scaffold (the `create_fixture` action): the
/// workspace-relative `fixture_ref` a workspace-fixture task should reference,
/// plus the absolute path for display. Mirrors the gateway's
/// `/benchmark-authoring/fixture` response; produced by the runtime broker from
/// `benchmarks::materialize_fixture` (`tools` cannot depend on `benchmarks`).
/// `kind` is `"custom"` when the fixture was written from inline `files`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkFixtureInfo {
    pub kind: String,
    pub fixture_ref: String,
    pub path: String,
}

/// One inline file of a custom fixture (`create_fixture` with `files`): a
/// fixture-relative path plus its text content.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FixtureFile {
    pub path: String,
    pub content: String,
}

// ---------------------------------------------------------------------------
// Control tool (mutation)
// ---------------------------------------------------------------------------

/// Argument payload for `benchmark_control`. The `action` selects the
/// operation; the remaining fields are the union of every action's inputs and
/// are validated per-action (same pattern as the `workspace` / `project_memory`
/// multi-action tools).
#[derive(Debug, Deserialize)]
struct BenchmarkControlArgs {
    action: String,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    definition: Option<memory::BenchmarkDefinition>,
    #[serde(default)]
    scaffold: Option<BenchmarkScaffoldSpec>,
    /// create: store the suite under this id instead of the template's — a
    /// fork. A stored definition is immutable once runs exist, so this is
    /// how the current template is measured beside an existing suite's
    /// history.
    #[serde(default)]
    new_id: Option<String>,
    /// create / validate: import the definition from this workspace-relative
    /// JSON file instead of an inline `definition` object — file-based
    /// authoring for large benchmarks (compose with `workspace_patch` so the
    /// write is checkpointed and `/undo`-able).
    #[serde(default)]
    from_path: Option<String>,
    /// upsert_task: the task to insert or replace (matched by `task_id`).
    #[serde(default)]
    task: Option<memory::BenchmarkTask>,
    /// upsert_task: bulk form — insert or replace several tasks in one call,
    /// applied in order (each matched by `task_id`). Same incremental
    /// authoring as `task`, without one approval stop and one model turn per
    /// task when filling a 30-task suite.
    #[serde(default)]
    tasks: Option<Vec<memory::BenchmarkTask>>,
    #[serde(default)]
    benchmark_id: Option<String>,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    agents: Option<Vec<String>>,
    #[serde(default)]
    temperature: Option<f32>,
    #[serde(default)]
    samples: Option<u32>,
    #[serde(default)]
    max_turns: Option<u32>,
    #[serde(default)]
    fixture_kind: Option<String>,
    #[serde(default)]
    fixture_path: Option<String>,
    /// create_fixture (custom mode): inline files to write under
    /// `fixture_ref` inside the configured agent workspace. Presence switches
    /// the action from preset-scaffold to custom-fixture mode.
    #[serde(default, alias = "files")]
    fixture_files: Option<Vec<FixtureFile>>,
    /// create_fixture (custom mode): the workspace-relative directory the
    /// files are written under (e.g. "fixtures/my-project"). Required with
    /// `fixture_files`.
    #[serde(default)]
    fixture_ref: Option<String>,
}

/// `benchmark_control` — create and run benchmarks, materialize fixture
/// scaffolds, and manage runs (cancel / delete / label). Use this when the user
/// asks to *do* something with benchmarks: "create an oxmark-14 benchmark",
/// "run it against DeepSeek and GLM", "set up a python coding fixture",
/// "cancel run X", "label this run v1". Mutating — under the `prompt` approval
/// policy each call stops for confirmation, since a run spends API credits and
/// spawns subprocesses.
#[derive(Debug, Default)]
pub struct BenchmarkControlTool;

#[async_trait]
impl Tool for BenchmarkControlTool {
    fn name(&self) -> &str {
        "benchmark_control"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/benchmark-control-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create", "validate", "upsert_task", "create_fixture", "run", "cancel", "delete_run", "delete_definition", "label"],
                        "description": "The operation. create: template|definition|scaffold|from_path. validate: dry-run. upsert_task: task|tasks. create_fixture: fixture_kind or fixture_files+fixture_ref. rest: run lifecycle."
                    },
                    "template": {
                        "type": "string",
                        "enum": shared::api::BENCHMARK_TEMPLATE_IDS,
                        "description": "create: built-in suite to instantiate."
                    },
                    "definition": {
                        "type": "object",
                        "description": "create / validate: a full BenchmarkDefinition. Shape: benchmark_inspect get_definition."
                    },
                    "new_id": {
                        "type": "string",
                        "description": "create: store the suite under this id — a fork (the same tasks, the suite's own identity)."
                    },
                    "from_path": {
                        "type": "string",
                        "description": "create / validate: workspace-relative JSON file with the definition (write it with workspace_patch first)."
                    },
                    "task": {
                        "type": "object",
                        "description": "upsert_task: one BenchmarkTask (matched by task_id). Several: `tasks`."
                    },
                    "tasks": {
                        "type": "array",
                        "description": "upsert_task bulk: BenchmarkTask objects applied in order.",
                        "items": { "type": "object" }
                    },
                    "scaffold": {
                        "type": "object",
                        "description": "create: {id, name, description?, steps: [string]} — one task per step."
                    },
                    "benchmark_id": {
                        "type": "string",
                        "description": "upsert_task / run / delete_definition: the benchmark id."
                    },
                    "run_id": {
                        "type": "string",
                        "description": "cancel / delete_run / label: the run id (full or short prefix)."
                    },
                    "agents": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "run: target agent ids; omit or [\"auto\"] for the default. See benchmark_inspect list_targets."
                    },
                    "temperature": {
                        "type": "number",
                        "description": "run: [0.0, 2.0]; default 0.0 (greedy)."
                    },
                    "samples": {
                        "type": "integer",
                        "description": "run: 1-8 per cell; >1 enables majority-vote scoring."
                    },
                    "max_turns": {
                        "type": "integer",
                        "description": "run: per-task iteration cap override."
                    },
                    "label": {
                        "type": "string",
                        "description": "label: the label text (≤200 chars); omit to clear."
                    },
                    "fixture_kind": {
                        "type": "string",
                        "enum": shared::api::FIXTURE_SCAFFOLD_IDS,
                        "description": "create_fixture preset mode: the scaffold to materialize."
                    },
                    "fixture_path": {
                        "type": "string",
                        "description": "create_fixture preset mode: destination directory; default fixtures/<kind>."
                    },
                    "fixture_files": {
                        "type": "array",
                        "description": "create_fixture: inline {path, content} files relative to fixture_ref; omit fixture_kind.",
                        "items": { "type": "object" }
                    },
                    "fixture_ref": {
                        "type": "string",
                        "description": "create_fixture: destination directory for inline files; default fixtures/<ref>."
                    }
                },
                "required": ["action"]
            }),
        )
        .with_short_description("Create, run, cancel, or label benchmarks (mutates).")
    }

    /// Mutates benchmark state (and a `run` action queues real agent work that
    /// spends credits). Serial + approval-gated under `prompt`; excluded from
    /// plan mode / the phase gate.
    fn is_mutation(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let broker = require_broker(&ctx)?;
        let args: BenchmarkControlArgs = serde_json::from_value(params)?;
        match args.action.as_str() {
            "create" => {
                let definition = self
                    .resolve_create_input(
                        &ctx,
                        args.template,
                        args.definition,
                        args.scaffold,
                        args.from_path,
                        args.new_id.clone(),
                    )
                    .await?;
                let definition = broker.create_benchmark(definition).await?;
                let summary = format!(
                    "Created benchmark `{}` (v{}, {} tasks).",
                    definition.benchmark_id,
                    definition.version,
                    definition.tasks.len()
                );
                Ok(json_result(
                    self.name(),
                    summary,
                    &definition_summary(&definition),
                ))
            }
            "validate" => {
                let definition = self
                    .resolve_create_input(
                        &ctx,
                        args.template,
                        args.definition,
                        args.scaffold,
                        args.from_path,
                        args.new_id.clone(),
                    )
                    .await?;
                let errors = broker.validate_benchmark(definition).await?;
                if errors.is_empty() {
                    Ok(text_result(
                        self.name(),
                        "Valid — the definition passes every authoring check. Persist it with \
                         action=create."
                            .to_string(),
                    ))
                } else {
                    let mut lines = vec![format!(
                        "{} authoring error(s) — nothing was persisted:",
                        errors.len()
                    )];
                    lines.extend(errors.iter().map(|error| format!("- {error}")));
                    Ok(text_result(self.name(), lines.join("\n")))
                }
            }
            "upsert_task" => {
                let benchmark_id = require("benchmark_id", args.benchmark_id)?;
                // Single or bulk: `tasks` applies each in order through the
                // same upsert path, so a 30-task fill is one approval stop and
                // one summary — not 30 turns.
                let tasks: Vec<memory::BenchmarkTask> = match (args.task, args.tasks) {
                    (Some(_task), extra) if extra.as_ref().is_some_and(|t| !t.is_empty()) => {
                        return Err(Error::Tool(
                            "Provide either `task` (one) or `tasks` (bulk) for upsert_task, not both."
                                .to_string(),
                        ))
                    }
                    (Some(task), _) => vec![task],
                    (None, Some(tasks)) if !tasks.is_empty() => tasks,
                    (None, _) => {
                        return Err(Error::Tool(
                            "Missing required argument `task` or `tasks` for upsert_task."
                                .to_string(),
                        ))
                    }
                };
                let applied = tasks.len();
                let mut definition = None;
                for task in tasks {
                    definition = Some(broker.upsert_task(benchmark_id.clone(), task).await?);
                }
                let definition = definition.expect("non-empty task list was applied");
                let summary = format!(
                    "Upserted {applied} task(s) into `{}` (now v{}, {} tasks).",
                    definition.benchmark_id,
                    definition.version,
                    definition.tasks.len()
                );
                Ok(json_result(
                    self.name(),
                    summary,
                    &definition_summary(&definition),
                ))
            }
            "create_fixture" => {
                // Custom mode (inline files) and preset mode (scaffold kind)
                // are mutually exclusive; custom wins the ambiguity check.
                let custom = args.fixture_files.clone().unwrap_or_default();
                let fixture = if !custom.is_empty() {
                    if args.fixture_kind.is_some() {
                        return Err(Error::Tool(
                            "create_fixture: pass either fixture_kind (preset scaffold) or fixture_files (custom fixture), not both".into(),
                        ));
                    }
                    let fixture_ref = args.fixture_ref.clone().ok_or_else(|| {
                        Error::Tool(
                            "create_fixture: fixture_ref is required with fixture_files (the workspace-relative directory to write, e.g. \"fixtures/my-project\")".into(),
                        )
                    })?;
                    broker
                        .create_fixture(String::new(), None, custom, Some(fixture_ref))
                        .await?
                } else {
                    let kind = require("fixture_kind", args.fixture_kind)?;
                    broker
                        .create_fixture(kind, args.fixture_path, Vec::new(), None)
                        .await?
                };
                let summary = fixture_result_summary(&ctx, &fixture);
                Ok(text_result(self.name(), summary))
            }
            "run" => {
                let benchmark_id = require("benchmark_id", args.benchmark_id)?;
                let run = broker
                    .start_run(
                        benchmark_id,
                        shared::api::CreateBenchmarkRunRequest {
                            agents: args.agents.unwrap_or_default(),
                            temperature: args.temperature,
                            samples: args.samples,
                            max_turns: args.max_turns,
                            reasoning_effort: None,
                            // The chat tool's wire schema has no room for a
                            // fan-out knob (its per-tool budget is already at
                            // the ceiling), so a chat-launched run inherits the
                            // definition's default, else the gateway setting.
                            // Operators set a per-run width from the desktop or
                            // `benchmark run --cell-concurrency`.
                            cell_concurrency: None,
                        },
                    )
                    .await?;
                let targets = run.target_agents.join(", ");
                let task_count = run.metadata.get("task_count").and_then(|v| v.as_u64());
                let summary = format!(
                    "Queued run `{}` for `{}` against [{}].{} Poll progress with benchmark_inspect \
                     (action=get_run, run_id={}, wait_seconds=…).",
                    run.run_id,
                    run.benchmark_id,
                    targets,
                    task_count
                        .map(|n| format!(" {n} task cells."))
                        .unwrap_or_default(),
                    run.run_id,
                );
                Ok(json_result(self.name(), summary, &run_summary(&run)))
            }
            "cancel" => {
                let run_id = require("run_id", args.run_id)?;
                let run = broker.cancel_run(run_id.clone()).await?;
                let summary = match run {
                    Some(run) => format!(
                        "Cancelled run `{}` (status: {}). Note: authoring side effects from this \
                         session (fixtures, definition upserts) are not rolled back — delete any \
                         temporary definitions with delete_definition.",
                        run.run_id, run.status
                    ),
                    None => format!("No benchmark run matched `{run_id}`."),
                };
                Ok(text_result(self.name(), summary))
            }
            "delete_run" => {
                let run_id = require("run_id", args.run_id)?;
                broker.delete_run(run_id.clone()).await?;
                Ok(text_result(self.name(), format!("Deleted run `{run_id}`.")))
            }
            "delete_definition" => {
                let benchmark_id = require("benchmark_id", args.benchmark_id)?;
                broker.delete_definition(benchmark_id.clone()).await?;
                Ok(text_result(
                    self.name(),
                    format!("Deleted benchmark `{benchmark_id}`."),
                ))
            }
            "label" => {
                let run_id = require("run_id", args.run_id)?;
                let normalized = args
                    .label
                    .map(|label| label.trim().to_string())
                    .filter(|label| !label.is_empty());
                let run = broker.label_run(run_id.clone(), normalized).await?;
                let summary = match run {
                    Some(run) => match &run.label {
                        Some(label) => format!("Set label on `{}` to \"{}\".", run.run_id, label),
                        None => format!("Cleared label on `{}`.", run.run_id),
                    },
                    None => format!("No benchmark run matched `{run_id}`."),
                };
                Ok(text_result(self.name(), summary))
            }
            other => Err(Error::Tool(format!(
                "Unknown benchmark_control action `{other}`. Valid actions: create, validate, \
                 upsert_task, create_fixture, run, cancel, delete_run, delete_definition, label."
            ))),
        }
    }
}

impl BenchmarkControlTool {
    /// Resolve a create/validate input (template / inline definition /
    /// scaffold / `from_path` file import) into a create request, enforcing
    /// mutual exclusivity. `from_path` reads a workspace-relative JSON file —
    /// the file-based authoring path that keeps a large definition out of one
    /// tool-call payload and under checkpoints//undo.
    async fn resolve_create_input(
        &self,
        ctx: &ToolContext,
        template: Option<String>,
        definition: Option<memory::BenchmarkDefinition>,
        scaffold: Option<BenchmarkScaffoldSpec>,
        from_path: Option<String>,
        new_id: Option<String>,
    ) -> Result<BenchmarkCreateRequest> {
        let inputs = [
            template.is_some(),
            definition.is_some(),
            scaffold.is_some(),
            from_path.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count();
        if inputs > 1 {
            return Err(Error::Tool(
                "Provide only one of template, definition, scaffold, or from_path.".to_string(),
            ));
        }
        if let Some(path) = from_path {
            let body = read_workspace_json_file(&ctx.workspace, &path)?;
            let definition: memory::BenchmarkDefinition =
                serde_json::from_str(&body).map_err(|error| {
                    Error::Tool(format!(
                        "`{path}` is not a valid BenchmarkDefinition JSON: {error}"
                    ))
                })?;
            return Ok(BenchmarkCreateRequest {
                template: None,
                definition: Some(definition),
                scaffold: None,
                new_id,
            });
        }
        Ok(BenchmarkCreateRequest {
            template,
            definition,
            scaffold,
            new_id,
        })
    }
}

// ---------------------------------------------------------------------------
// Inspect tool (read-only)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct BenchmarkInspectArgs {
    action: String,
    #[serde(default)]
    benchmark_id: Option<String>,
    #[serde(default)]
    run_id: Option<String>,
    /// get_definition: read one task from the definition instead of the whole
    /// thing (task ids come from list_definitions' summary rows).
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    target_agent: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    /// scorecard: `"markdown"` (default) or `"json"`.
    #[serde(default)]
    format: Option<String>,
    /// get_run: block-poll until terminal or this many seconds elapse (≤600).
    #[serde(default)]
    wait_seconds: Option<u32>,
    /// authoring: which section of the authoring docs to fetch. Omitted
    /// returns the short section index; `all` returns the entire payload.
    #[serde(default)]
    section: Option<String>,
}

/// `benchmark_inspect` — read benchmark state: list definitions (summary
/// rows), read one definition or task back in full, list/get runs, render a
/// scorecard, list configured targets, or fetch authoring metadata. List
/// responses are deliberately summary-shaped (ids, statuses, scores — no
/// embedded definition snapshots or per-task scoring details): a 10-run page
/// once serialized to 388 KB against the 2 KB tool budget, >99% of it stored
/// but never readable. Depth lives one call away: `get_definition` for a
/// definition/task, `get_run` for a run's full row.
/// Read-only — safe in plan mode and parallel with other reads.
#[derive(Debug, Default)]
pub struct BenchmarkInspectTool;

#[async_trait]
impl Tool for BenchmarkInspectTool {
    fn name(&self) -> &str {
        "benchmark_inspect"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/benchmark-inspect-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list_definitions", "get_definition", "list_runs", "get_run", "scorecard", "list_targets", "authoring"],
                        "description": "What to read. list_definitions: summary rows (ids, names, task counts — no task prompts). get_definition: one full definition, or one task with task_id. list_runs: summary rows. get_run: one run in full (task_runs, scoring details, definition snapshot)."
                    },
                    "benchmark_id": {
                        "type": "string",
                        "description": "list_definitions / get_definition / list_runs: restrict to one benchmark."
                    },
                    "task_id": {
                        "type": "string",
                        "description": "get_definition: return just this task (id from list_definitions' task list)."
                    },
                    "run_id": {
                        "type": "string",
                        "description": "get_run / scorecard: the run id (full or short prefix)."
                    },
                    "target_agent": {
                        "type": "string",
                        "description": "list_runs: restrict to one target agent."
                    },
                    "status": {
                        "type": "string",
                        "description": "list_runs: restrict to one status (queued/running/complete/partial/failed/cancelled)."
                    },
                    "limit": { "type": "integer", "description": "list_runs: page size (default 25, max 250)." },
                    "offset": { "type": "integer", "description": "list_runs: pagination offset." },
                    "format": {
                        "type": "string",
                        "enum": ["markdown", "json"],
                        "description": "scorecard: output format. Default markdown."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "get_run: block-poll until the run is terminal or this many seconds pass (max 600). Omit to return immediately."
                    },
                    "section": {
                        "type": "string",
                        "description": "authoring: which authoring docs section to fetch (templates, task_shapes, scoring, verification, command_policy, harness, fixtures, examples, tool_catalog, starter, all). Omit for the short section index — the full payload is large and truncated at the tool budget."
                    }
                },
                "required": ["action"]
            }),
        )
        .with_short_description("Read benchmark definitions, runs, and scorecards (read-only).")
    }

    /// Read-only.
    fn is_mutation(&self) -> bool {
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let broker = require_broker(&ctx)?;
        let args: BenchmarkInspectArgs = serde_json::from_value(params)?;
        match args.action.as_str() {
            "list_definitions" => {
                let mut defs = broker.list_definitions().await?;
                if let Some(benchmark_id) = args.benchmark_id.as_deref() {
                    defs.retain(|def| def.benchmark_id == benchmark_id);
                }
                let summaries: Vec<serde_json::Value> =
                    defs.iter().map(definition_summary).collect();
                let summary = format!(
                    "{} benchmark definition(s). Read one in full with action=get_definition.",
                    summaries.len()
                );
                Ok(json_result(self.name(), summary, &summaries))
            }
            "get_definition" => {
                let benchmark_id = require("benchmark_id", args.benchmark_id)?;
                match broker.get_definition(benchmark_id.clone()).await? {
                    Some(definition) => match args.task_id.as_deref() {
                        Some(task_id) => {
                            match definition.tasks.iter().find(|task| task.task_id == task_id) {
                                Some(task) => Ok(json_result(
                                    self.name(),
                                    format!("Task `{task_id}` of `{}`.", definition.benchmark_id),
                                    task,
                                )),
                                None => {
                                    let ids: Vec<&str> = definition
                                        .tasks
                                        .iter()
                                        .map(|t| t.task_id.as_str())
                                        .collect();
                                    Ok(text_result(
                                        self.name(),
                                        format!(
                                            "No task `{task_id}` in `{}`. Tasks: {}",
                                            definition.benchmark_id,
                                            ids.join(", ")
                                        ),
                                    ))
                                }
                            }
                        }
                        None => Ok(json_result(
                            self.name(),
                            format!(
                                "Benchmark `{}` (v{}, {} tasks).",
                                definition.benchmark_id,
                                definition.version,
                                definition.tasks.len()
                            ),
                            &definition,
                        )),
                    },
                    None => Ok(text_result(
                        self.name(),
                        format!("No benchmark definition matched `{benchmark_id}`."),
                    )),
                }
            }
            "list_runs" => {
                let limit = args.limit.unwrap_or(25).clamp(1, 250);
                let query = memory::BenchmarkRunQuery {
                    benchmark_id: args.benchmark_id,
                    target_agent: args.target_agent,
                    status: args.status,
                    limit,
                    offset: args.offset.unwrap_or(0),
                };
                let runs = broker.list_runs(query).await?;
                let summaries: Vec<serde_json::Value> = runs.iter().map(run_summary).collect();
                let summary = format!(
                    "{} benchmark run(s). Full row for one run: action=get_run.",
                    summaries.len()
                );
                Ok(json_result(self.name(), summary, &summaries))
            }
            "get_run" => {
                let run_id = require("run_id", args.run_id)?;
                let wait = args.wait_seconds.unwrap_or(0).min(600);
                let run = broker.get_run(run_id, (wait > 0).then_some(wait)).await?;
                match run {
                    Some(run) => {
                        let summary = summarize_run(&run);
                        Ok(json_result(self.name(), summary, &run))
                    }
                    None => Ok(text_result(
                        self.name(),
                        "No benchmark run matched that id.".to_string(),
                    )),
                }
            }
            "scorecard" => {
                let run_id = require("run_id", args.run_id)?;
                let format = args.format.unwrap_or_else(|| "markdown".to_string());
                if !matches!(format.as_str(), "markdown" | "json") {
                    return Err(Error::Tool(
                        "scorecard format must be \"markdown\" or \"json\".".to_string(),
                    ));
                }
                match broker.scorecard(run_id, format.clone()).await? {
                    Some(scorecard) => {
                        if format == "markdown" {
                            // Markdown is already human-readable — return it raw.
                            Ok(text_result(self.name(), scorecard.content))
                        } else {
                            Ok(json_result(
                                self.name(),
                                format!("Scorecard for run `{}` (json).", scorecard.run_id),
                                &scorecard,
                            ))
                        }
                    }
                    None => Ok(text_result(
                        self.name(),
                        "No scorecard available for that run yet.".to_string(),
                    )),
                }
            }
            "list_targets" => {
                let targets = broker.list_targets().await?;
                let summary = format!(
                    "{} target(s) available: {}",
                    targets.len(),
                    targets
                        .iter()
                        .map(|t| t.id.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                Ok(json_result(self.name(), summary, &targets))
            }
            "authoring" => {
                // The authoring docs are sectioned (benches_ watch P2): the
                // full payload once serialized past the tool budget and was
                // truncated identically on every call, so a bare call returns
                // the short section index and each section is one call away —
                // the summary-rows + get_definition pattern, applied to docs.
                let section = args
                    .section
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match section {
                    None => Ok(json_result(
                        self.name(),
                        "Benchmark authoring docs (sectioned). Re-call authoring with {section: <id>} \
                         — 'all' returns the entire payload but is large."
                            .to_string(),
                        &broker.authoring_section_index(),
                    )),
                    Some("all") => {
                        let metadata = broker.authoring().await?;
                        Ok(json_result(
                            self.name(),
                            "Benchmark authoring metadata (full payload).".to_string(),
                            &metadata,
                        ))
                    }
                    Some(section) => {
                        let value = broker.authoring_section(section).ok_or_else(|| {
                            Error::Tool(format!(
                                "Unknown authoring section `{section}`. Valid sections: templates, \
                                 task_shapes, scoring, verification, command_policy, harness, \
                                 fixtures, examples, tool_catalog, starter, all."
                            ))
                        })?;
                        Ok(json_result(
                            self.name(),
                            format!("Benchmark authoring docs — section `{section}`."),
                            &value,
                        ))
                    }
                }
            }
            other => Err(Error::Tool(format!(
                "Unknown benchmark_inspect action `{other}`. Valid actions: list_definitions, \
                 get_definition, list_runs, get_run, scorecard, list_targets, authoring."
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Factory
// ---------------------------------------------------------------------------

/// Factory for the benchmark control + inspect tools. The runtime registers
/// these in the immutable generation catalog; the active per-run broker arrives
/// through `RunBindings::benchmark_control` → `ToolContext::benchmark_control`.
/// Mirrors `bench_query::benchmark_tools()` and `consult::consult_tools()`.
pub fn benchmark_control_tools() -> Vec<std::sync::Arc<dyn Tool>> {
    vec![
        std::sync::Arc::new(BenchmarkControlTool) as std::sync::Arc<dyn Tool>,
        std::sync::Arc::new(BenchmarkInspectTool) as std::sync::Arc<dyn Tool>,
    ]
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn require_broker(ctx: &ToolContext) -> Result<&std::sync::Arc<dyn BenchmarkControlBroker>> {
    ctx.benchmark_control.as_ref().ok_or_else(|| {
        Error::Tool(
            "benchmark tools are not available: this run was not armed with a benchmark control \
             broker. Either [benchmark_control] is disabled, or no store/agent pool is \
             configured."
                .to_string(),
        )
    })
}

/// Require a non-empty optional argument, naming it in the error.
fn require(name: &'static str, value: Option<String>) -> Result<String> {
    let value = value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            Error::Tool(format!(
                "Missing required argument `{name}` for this action."
            ))
        })?;
    Ok(value)
}

fn text_result(tool_name: &str, output: String) -> ToolResult {
    ToolResult {
        tool_name: tool_name.to_string(),
        output,
        error: None,
        data: None,
    }
}

fn json_result<T: serde::Serialize>(tool_name: &str, summary: String, value: &T) -> ToolResult {
    let output = serde_json::to_string_pretty(value)
        .map_err(|e| Error::Serialization(format!("serialize benchmark result: {e}")))
        .map(|json| format!("{summary}\n\n```json\n{json}\n```"))
        .unwrap_or_else(|e| format!("{summary}\n\n(serialize error: {e})"));
    ToolResult {
        tool_name: tool_name.to_string(),
        output,
        error: None,
        data: None,
    }
}

/// A terse, model-readable run summary — status, score, pass/fail counts, and
/// current progress — so a weak model can answer "is it done?" without parsing
/// the full JSON.
fn summarize_run(run: &memory::BenchmarkRun) -> String {
    let task_count = run.metadata.get("task_count").and_then(|v| v.as_u64());
    let current = run
        .metadata
        .get("current_task_index")
        .and_then(|v| v.as_u64());
    let progress = match (current, task_count) {
        (Some(i), Some(n)) if n > 0 => format!(" {i}/{n} cells,"),
        _ => String::new(),
    };
    format!(
        "Run `{}` — {}{} passed {} failed, score {:.0}%.",
        run.run_id,
        progress,
        run.passed,
        run.failed,
        run.score * 100.0
    )
}

/// Summary-shaped definition row: header + task ids/titles, NO task prompts or
/// scoring bodies — the full row is one `get_definition` call away. A 4-definition
/// listing once serialized to 57 KB because every task prompt rode along.
fn definition_summary(definition: &memory::BenchmarkDefinition) -> serde_json::Value {
    serde_json::json!({
        "benchmark_id": definition.benchmark_id,
        "name": definition.name,
        "description": definition.description,
        "version": definition.version,
        "task_count": definition.tasks.len(),
        "tasks": definition.tasks.iter().map(|task| serde_json::json!({
            "task_id": task.task_id,
            "name": task.name,
            "fixture_kind": task.fixture_kind,
        })).collect::<Vec<_>>(),
        "updated_at": definition.updated_at,
    })
}

/// Summary-shaped run row: the fields a listing answers questions with —
/// NO `metadata` (it embeds the entire `definition_snapshot`, all task
/// prompts) and NO `task_runs` (per-cell `scoring_details`). Those ride only
/// on `get_run`, which is the documented depth read.
fn run_summary(run: &memory::BenchmarkRun) -> serde_json::Value {
    let task_count = run.metadata.get("task_count").and_then(|v| v.as_u64());
    let current = run
        .metadata
        .get("current_task_index")
        .and_then(|v| v.as_u64());
    serde_json::json!({
        "run_id": run.run_id,
        "benchmark_id": run.benchmark_id,
        "label": run.label,
        "status": run.status,
        "score": run.score,
        "passed": run.passed,
        "failed": run.failed,
        "target_agents": run.target_agents,
        "progress": match (current, task_count) {
            (Some(i), Some(n)) if n > 0 => serde_json::json!({"cell": i, "of": n}),
            _ => serde_json::Value::Null,
        },
        "definition_version": run.definition_version,
        "started_at": run.started_at,
        "finished_at": run.finished_at,
    })
}

/// Upper bound on a `from_path` import (a 30-task definition is ~100 KB; the
/// cap exists so a bad path into a huge log cannot be read wholesale).
const MAX_DEFINITION_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Read a definition JSON file from the session workspace. Workspace-relative
/// only — absolute paths, `~`, and any `..` component are rejected with the
/// same dialect the file tools use.
fn read_workspace_json_file(workspace: &std::path::Path, from_path: &str) -> Result<String> {
    let path = resolve_workspace_relative(workspace, from_path)?;
    let metadata = std::fs::metadata(&path)
        .map_err(|error| Error::Tool(format!("Cannot read `{from_path}`: {error}")))?;
    if metadata.len() > MAX_DEFINITION_FILE_BYTES {
        return Err(Error::Tool(format!(
            "`{from_path}` is {} bytes; the import cap is {MAX_DEFINITION_FILE_BYTES}. Split the \
             definition or author it task-by-task with upsert_task.",
            metadata.len()
        )));
    }
    std::fs::read_to_string(&path)
        .map_err(|error| Error::Tool(format!("Cannot read `{from_path}`: {error}")))
}

/// Resolve a workspace-relative path, rejecting absolute paths, `~`, and
/// traversal up front (the same contract the workspace file tools enforce).
fn resolve_workspace_relative(
    workspace: &std::path::Path,
    relative: &str,
) -> Result<std::path::PathBuf> {
    let trimmed = relative.trim();
    if trimmed.is_empty() {
        return Err(Error::Tool("Path must not be empty.".to_string()));
    }
    if trimmed.starts_with('~') || std::path::Path::new(trimmed).is_absolute() {
        return Err(Error::Tool(format!(
            "Path `{trimmed}` is not allowed. Use a workspace-relative path instead."
        )));
    }
    let joined = workspace.join(trimmed);
    for component in joined.components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err(Error::Tool(format!(
                "Path `{trimmed}` cannot contain '..' — potential directory traversal"
            )));
        }
    }
    Ok(joined)
}

/// Recursively copy a small directory tree (fixture scaffolds are a handful of
/// text files). Missing source or any error is the caller's problem — the
/// copy is a best-effort readability affordance, never the materialization
/// itself.
fn copy_dir_recursive(source: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let entry_type = entry.file_type()?;
        let target = dest.join(entry.file_name());
        if entry_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// The `create_fixture` result text. The scaffold materializes under the
/// benchmark workspace root (where run-time `fixture_ref` resolution happens);
/// when the authoring session's sandbox is a DIFFERENT directory, the model
/// could not read the scaffold at all and burned ~6 turns discovering that the
/// two worlds are disconnected (the `benches_` thread's ENOENT loop). Fix:
/// copy the scaffold into the session workspace for reading, and say plainly
/// where each copy lives and what `fixture_ref` to use in tasks.
fn fixture_result_summary(ctx: &ToolContext, fixture: &BenchmarkFixtureInfo) -> String {
    let reference_line = format!(
        "Reference it from a task with fixture_kind \"workspace\" and fixture_ref \"{}\".",
        fixture.fixture_ref
    );
    let fixture_inside_session = std::fs::canonicalize(&fixture.path)
        .ok()
        .and_then(|canonical| {
            std::fs::canonicalize(&ctx.workspace)
                .ok()
                .map(|workspace| canonical.starts_with(workspace))
        })
        .unwrap_or(false);
    if fixture_inside_session {
        return format!(
            "Materialized fixture `{}` at `{}` (readable in your workspace). {reference_line}",
            fixture.kind, fixture.fixture_ref
        );
    }
    // Outside the session sandbox: best-effort readable copy + explicit
    // statement of the two locations.
    let session_copy = resolve_workspace_relative(&ctx.workspace, &fixture.fixture_ref);
    let copied = match session_copy {
        Ok(dest) if !dest.exists() => {
            copy_dir_recursive(std::path::Path::new(&fixture.path), &dest).is_ok()
        }
        Ok(_) => true, // a previous copy (or the same dir) is already there
        Err(_) => false,
    };
    if copied {
        format!(
            "Materialized fixture `{}`. The task-time copy lives at `{}` (the benchmark workspace \
             root — outside your session sandbox, NOT readable directly). A readable copy is at \
             `{}` in your workspace. {reference_line} The run-time harness resolves fixture_ref \
             from the benchmark workspace root, so keep pointing tasks at \"{}\".",
            fixture.kind, fixture.path, fixture.fixture_ref, fixture.fixture_ref
        )
    } else {
        format!(
            "Materialized fixture `{}` at `{}` — that path is the benchmark workspace root, \
             OUTSIDE your session sandbox: the file tools cannot read it from here. {reference_line} \
             At run time the harness resolves fixture_ref from the benchmark workspace root.",
            fixture.kind, fixture.path
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn control_tool_is_a_mutation() {
        let tool = BenchmarkControlTool;
        assert!(tool.is_mutation());
    }

    #[test]
    fn inspect_tool_is_readonly() {
        let tool = BenchmarkInspectTool;
        assert!(!tool.is_mutation());
    }

    #[test]
    fn both_tools_carry_a_distilled_short_description() {
        // The `builtins_have_distilled_short_descriptions` drift guard requires
        // every curated tool to carry a one-liner. Pin it here so a future edit
        // can't silently drop it.
        let control = BenchmarkControlTool.schema();
        let inspect = BenchmarkInspectTool.schema();
        assert!(
            control.short_description.is_some(),
            "benchmark_control must carry a short_description"
        );
        assert!(
            inspect.short_description.is_some(),
            "benchmark_inspect must carry a short_description"
        );
    }

    #[test]
    fn factory_returns_both_tools() {
        let tools = benchmark_control_tools();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"benchmark_control"));
        assert!(names.contains(&"benchmark_inspect"));
    }

    #[test]
    fn schema_enums_render_from_the_shared_catalog_consts() {
        // C5-A drift guard: the fixture enum advertised only
        // python-coding-project for a release after the long-horizon and
        // harness-abilities scaffolds landed — a hand-written literal list
        // with no test. Both enums must now render the shared consts so the
        // schema cannot fall behind the catalogs it advertises.
        let schema = serde_json::to_value(BenchmarkControlTool.schema().parameters.as_ref())
            .unwrap_or_else(|error| panic!("control schema serializes: {error}"));
        let template_enum = schema["properties"]["template"]["enum"]
            .as_array()
            .expect("template enum is an array")
            .iter()
            .map(|value| value.as_str().expect("string id"))
            .collect::<Vec<_>>();
        assert_eq!(template_enum, shared::api::BENCHMARK_TEMPLATE_IDS.to_vec());
        let fixture_enum = schema["properties"]["fixture_kind"]["enum"]
            .as_array()
            .expect("fixture enum is an array")
            .iter()
            .map(|value| value.as_str().expect("string id"))
            .collect::<Vec<_>>();
        assert_eq!(fixture_enum, shared::api::FIXTURE_SCAFFOLD_IDS.to_vec());
        assert!(
            fixture_enum.contains(&"long-horizon-agentic"),
            "the fixture scaffolds must be advertised, not just python-coding-project"
        );
    }

    #[test]
    fn control_schema_advertises_every_action() {
        // The action enum is the model's discoverable surface; a missing entry
        // means the operation is unreachable from chat even though the broker
        // supports it.
        let schema = BenchmarkControlTool.schema();
        let actions = schema.parameters["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum is an array")
            .iter()
            .filter_map(|value| value.as_str())
            .collect::<Vec<_>>();
        for action in [
            "create",
            "validate",
            "upsert_task",
            "create_fixture",
            "run",
            "cancel",
            "delete_run",
            "delete_definition",
            "label",
        ] {
            assert!(actions.contains(&action), "missing action {action}");
        }
        // The fixture inputs exist and point at the authoring metadata.
        assert!(schema.parameters["properties"]["fixture_kind"].is_object());
        assert!(schema.parameters["properties"]["fixture_path"].is_object());
        // The file-import + task-upsert inputs exist (single + bulk).
        assert!(schema.parameters["properties"]["from_path"].is_object());
        assert!(schema.parameters["properties"]["task"].is_object());
        assert!(schema.parameters["properties"]["tasks"]["type"] == "array");
    }

    #[test]
    fn inspect_schema_advertises_get_definition() {
        let schema = BenchmarkInspectTool.schema();
        let actions = schema.parameters["properties"]["action"]["enum"]
            .as_array()
            .expect("action enum is an array")
            .iter()
            .filter_map(|value| value.as_str())
            .collect::<Vec<_>>();
        for action in [
            "list_definitions",
            "get_definition",
            "list_runs",
            "get_run",
            "scorecard",
            "list_targets",
            "authoring",
        ] {
            assert!(actions.contains(&action), "missing action {action}");
        }
        assert!(schema.parameters["properties"]["task_id"].is_object());
    }

    #[test]
    fn run_summary_omits_the_firehose_fields() {
        // The listing shape must NOT embed the definition snapshot (run
        // metadata) or the per-cell task_runs with scoring details — a 10-run
        // page of full rows once serialized to 388 KB against the 2 KB tool
        // budget.
        let mut run = sample_run();
        run.metadata = serde_json::json!({
            "task_count": 14,
            "current_task_index": 8,
            "definition_snapshot": {"benchmark_id": "oxmark-14", "tasks": ["fat"]}
        });
        run.task_runs = vec![memory::BenchmarkTaskRun {
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,

            task_run_id: "tr1".to_string(),
            run_id: "r1".to_string(),
            task_id: "t".to_string(),
            target_agent: "auto".to_string(),
            requested_agent: None,
            selected_agent: None,
            model: None,
            provider_type: None,
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: Some(1),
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
            scoring_details: serde_json::json!({"expected": "x", "actual": "long"}),
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }];
        let summary = run_summary(&run);
        let rendered = serde_json::to_string(&summary).unwrap();
        assert!(rendered.contains("oxmark-14"), "id stays");
        assert!(
            !rendered.contains("definition_snapshot"),
            "no definition snapshot in list rows"
        );
        assert!(
            !rendered.contains("scoring_details") && !rendered.contains("task_runs"),
            "no per-cell detail in list rows"
        );
        assert_eq!(summary["progress"]["of"], 14);
    }

    #[test]
    fn definition_summary_omits_task_prompts() {
        let mut definition = sample_definition();
        definition.tasks[0].prompt = "SECRET_PROMPT_BODY".to_string();
        let summary = definition_summary(&definition);
        let rendered = serde_json::to_string(&summary).unwrap();
        assert!(
            rendered.contains("my-bench:task_one"),
            "task id stays listed"
        );
        assert!(
            !rendered.contains("SECRET_PROMPT_BODY"),
            "task prompts must not ride on list rows"
        );
    }

    fn sample_run() -> memory::BenchmarkRun {
        memory::BenchmarkRun {
            run_id: "r1".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            status: "running".to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: chrono::Utc::now(),
            finished_at: None,
            score: 0.5,
            passed: 7,
            failed: 1,
            metadata: serde_json::json!({"task_count": 14, "current_task_index": 8}),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            label: None,
            definition_version: None,
            task_runs: Vec::new(),
        }
    }

    fn sample_definition() -> memory::BenchmarkDefinition {
        let now = chrono::Utc::now();
        memory::BenchmarkDefinition {
            benchmark_id: "my-bench".to_string(),
            name: "My Bench".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![memory::BenchmarkTask {
                turn_text_char_cap: None,
                render_check: None,
                additional_write_roots: Vec::new(),
                task_id: "my-bench:task_one".to_string(),
                benchmark_id: "my-bench".to_string(),
                ordinal: 0,
                name: "task one".to_string(),
                description: None,
                prompt: "prompt body".to_string(),
                fixture_kind: "inline".to_string(),
                fixture_ref: None,
                allowed_tools: Vec::new(),
                allowed_skills: Vec::new(),
                verification_commands: Vec::new(),
                scoring_rules: serde_json::json!({"expected_contains": "x"}),
                max_iterations: Some(2),
                timeout_seconds: Some(60),
                protected_paths: Vec::new(),
                command_policy: shared::command_policy::CommandPolicy::default(),
                network_policy: shared::command_policy::NetworkPolicy::default(),
                attachments: Vec::new(),
                allow_tools_on_image_turns: false,
                harness_features: Vec::new(),
                created_at: now,
                updated_at: now,
            }],
        }
    }

    // ── from_path import + workspace path resolution ───────────────────────

    #[test]
    fn resolve_workspace_relative_rejects_escape_and_absolute() {
        // `/etc/passwd` is a relative path on Windows (no drive prefix), so
        // the absolute-path case needs a platform-absolute path.
        let (workspace, outside_absolute) = if cfg!(windows) {
            (std::path::Path::new("C:/ws"), "C:/Windows/passwd")
        } else {
            (std::path::Path::new("/tmp/ws"), "/etc/passwd")
        };
        assert!(resolve_workspace_relative(workspace, "bench.json").is_ok());
        assert!(resolve_workspace_relative(workspace, "../escape.json").is_err());
        assert!(resolve_workspace_relative(workspace, outside_absolute).is_err());
        assert!(resolve_workspace_relative(workspace, "~/x.json").is_err());
        assert!(resolve_workspace_relative(workspace, "  ").is_err());
    }

    #[test]
    fn read_workspace_json_file_enforces_the_size_cap() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.json");
        std::fs::write(&big, "x".repeat(MAX_DEFINITION_FILE_BYTES as usize + 1)).unwrap();
        let error = read_workspace_json_file(dir.path(), "big.json")
            .expect_err("oversized file must be rejected");
        assert!(error.to_string().contains("import cap"), "{error}");
        assert!(error.to_string().contains("upsert_task"));
    }

    #[test]
    fn fixture_summary_states_both_locations_when_outside_the_session() {
        let gateway_root = tempfile::tempdir().unwrap();
        let session = tempfile::tempdir().unwrap();
        // Materialize a two-file scaffold by hand at the "gateway" root.
        let fixture_dir = gateway_root.path().join("fixtures/python-coding-project");
        std::fs::create_dir_all(fixture_dir.join("src")).unwrap();
        std::fs::write(fixture_dir.join("src/main.py"), "def main():\n    pass\n").unwrap();
        let fixture = BenchmarkFixtureInfo {
            kind: "python-coding-project".to_string(),
            fixture_ref: "fixtures/python-coding-project".to_string(),
            path: fixture_dir.to_string_lossy().into_owned(),
        };
        let ctx = ToolContext {
            workspace: session.path().to_path_buf(),
            ..bare_ctx()
        };
        let summary = fixture_result_summary(&ctx, &fixture);
        assert!(
            summary.contains("outside your session sandbox"),
            "the disconnection must be stated plainly: {summary}"
        );
        assert!(summary.contains("NOT readable directly"));
        assert!(summary.contains("fixture_ref \"fixtures/python-coding-project\""));
        // The readable copy landed in the session workspace.
        let copy = session
            .path()
            .join("fixtures/python-coding-project/src/main.py");
        assert!(copy.is_file(), "readable copy must exist in the session");
        assert!(summary.contains("readable copy"));
    }

    #[test]
    fn fixture_summary_is_simple_when_already_inside_the_session() {
        let workspace = tempfile::tempdir().unwrap();
        let fixture_dir = workspace.path().join("fixtures/python-coding-project");
        std::fs::create_dir_all(&fixture_dir).unwrap();
        let fixture = BenchmarkFixtureInfo {
            kind: "python-coding-project".to_string(),
            fixture_ref: "fixtures/python-coding-project".to_string(),
            path: fixture_dir.to_string_lossy().into_owned(),
        };
        let ctx = ToolContext {
            workspace: workspace.path().to_path_buf(),
            ..bare_ctx()
        };
        let summary = fixture_result_summary(&ctx, &fixture);
        assert!(
            !summary.contains("OUTSIDE"),
            "same-root materialization needs no disconnection note: {summary}"
        );
        assert!(summary.contains("readable in your workspace"));
    }

    // A ToolContext with no broker wired (the feature is off). Both tools must
    // surface the clear "not available" error rather than panicking.
    #[tokio::test]
    async fn control_tool_errors_clearly_when_broker_absent() {
        let tool = BenchmarkControlTool;
        let ctx = bare_ctx();
        let params = serde_json::json!({ "action": "list_definitions" });
        let err = tool
            .execute(ctx, params)
            .await
            .expect_err("must error when broker is absent");
        let message = err.to_string();
        assert!(
            message.contains("benchmark_control"),
            "unexpected: {message}"
        );
        assert!(message.contains("not available"), "unexpected: {message}");
    }

    #[tokio::test]
    async fn inspect_tool_errors_clearly_when_broker_absent() {
        let tool = BenchmarkInspectTool;
        let ctx = bare_ctx();
        let params = serde_json::json!({ "action": "list_runs" });
        let err = tool
            .execute(ctx, params)
            .await
            .expect_err("must error when broker is absent");
        assert!(err.to_string().contains("not available"));
    }

    fn bare_ctx() -> ToolContext {
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "c".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config::Config::default()),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        }
    }

    #[test]
    fn require_returns_trimmed_value() {
        assert_eq!(require("x", Some("  v  ".to_string())).unwrap(), "v");
    }

    #[test]
    fn require_errors_on_missing_or_empty() {
        assert!(require("x", None).is_err());
        assert!(require("x", Some("   ".to_string())).is_err());
    }

    #[test]
    fn summarize_run_reports_status_and_progress() {
        let mut run = memory::BenchmarkRun {
            run_id: "r1".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            status: "running".to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: chrono::Utc::now(),
            finished_at: None,
            score: 0.5,
            passed: 7,
            failed: 1,
            metadata: serde_json::json!({"task_count": 14, "current_task_index": 8}),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            label: None,
            definition_version: None,
            task_runs: Vec::new(),
        };
        let summary = summarize_run(&run);
        assert!(summary.contains("7"));
        assert!(summary.contains("8/14"));
        // No task_count → no progress fragment.
        run.metadata = serde_json::json!({});
        let summary = summarize_run(&run);
        assert!(!summary.contains("/14"));
    }
}
