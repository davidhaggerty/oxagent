use chrono::Utc;
use memory::{AttachmentKind, BenchmarkDefinition, BenchmarkRun, BenchmarkTask, MessageAttachment};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shared::command_policy::{CommandPolicy, NetworkPolicy};

pub mod ablation;
pub mod contamination;
pub mod discrimination;
pub mod render_check;
pub mod replay_gate;
pub mod runner;
pub mod scheduler;
pub mod skill_eval;
pub mod verification;
pub mod workspace_isolation;
pub use runner::{
    clear_current_task, recover_abandoned_runs, recover_orphaned_runs_on_startup, run_benchmark,
    run_progress_payload, AgentFacts, BenchmarkAgentInvoker, BenchmarkRunContext, PricingResolver,
    DEFAULT_BENCHMARK_SAMPLES,
};
pub use scheduler::{
    AcquireError, BenchmarkPermit, BenchmarkScheduler, CancelHandle, CancelReceiver,
    HEARTBEAT_INTERVAL, LEASE_TTL,
};
pub use workspace_isolation::{
    benchmark_workspaces_root, collect_changed_files, collect_changed_files_since,
    collect_changes_diff, collect_head_revision, copy_dir_all, git_repo_root, prepare_workspace,
    reset_workspace_to_baseline, resolve_fixture_root, safe_component,
    teardown_benchmark_workspaces, PreparedWorkspace, WorkspaceStrategy,
};

pub use contamination::{contamination_items, ContaminationItem, MIN_DISTINCTIVE_STRING_CHARS};
pub use discrimination::{
    discrimination_by_agent, discrimination_by_agent_against, discrimination_map,
    discrimination_map_against, AgentDiscrimination, TaskDiscrimination, CLASSIFICATION_CEILING,
    CLASSIFICATION_DISCRIMINATING, CLASSIFICATION_FLOOR, CLASSIFICATION_INSUFFICIENT,
};
pub mod analytics;
pub mod audit;
pub use analytics::{
    aggregate, is_terminal, model_comparisons, pivot, run_query_from_pivot, suite_health,
    Analytics, ModelComparison, BENCHMARK_RUN_PAGE_MAX,
};

pub mod artifacts;
pub mod definitions;
pub use definitions::{
    default_benchmark, definition_difference, fork_definition, free_tier_ladder_benchmark,
    harness_abilities_benchmark, jade_pagoda_garden_benchmark, long_horizon_agentic_benchmark,
    oxharness_benchmark, schema_refactor_benchmark, visual_voxel_benchmark,
};

pub mod scoring;
pub use scoring::{
    apply_review, failure_origin_of, finalize_run, new_run, origin_for, pending_review_count,
    render_scorecard, score_receipt, score_response, update_run_progress, valid_review_score,
    ORIGIN_HARNESS, ORIGIN_MODEL, ORIGIN_TIMEOUT, ORIGIN_UNKNOWN,
};
pub mod tool_failure;
#[cfg(test)]
pub(crate) use scoring::{bootstrap_score_ci, labeled_values_in_text, value_matches};
pub use tool_failure::{
    classify as classify_tool_failure, describe as describe_tool_failure,
    summarize as summarize_tool_failures, ToolFailures, CAUSE_ENVIRONMENT_REFUSAL,
    CAUSE_MODEL_ERROR, CAUSE_UNKNOWN, CAUSE_WORK_FAILED,
};

pub const OXMARK_14_ID: &str = "oxmark-14";
/// The scoring rule that hands a cell's verdict to a human: the cell runs and
/// persists its transcript/artifacts, but finalizes unscored until an operator
/// records a verdict. Exported so the runner, the memory layer, the gateway and
/// the desktop all name the mode with one string.
pub const HUMAN_REVIEW_RULE: &str = "human_review";
/// Visual-voxel suite: build artifacts whose visual result a person reads,
/// graded on structure the harness can read deterministically.
pub const VISUAL_VOXEL_ID: &str = "visual-voxel";
/// Jade Pagoda — Sunlit Voxel Garden: the human-reviewed visual showcase, and
/// the suite that shows what OxMark is for. One inline task, one art-direction
/// brief, one orbitable `pagoda.html`; the cell runs to completion and an
/// operator rates it, because "is this beautiful, legible voxel art" is a
/// judgement rather than a string match.
pub const JADE_PAGODA_GARDEN_ID: &str = "jade-pagoda-garden";
pub const SCHEMA_REFACTOR_5_ID: &str = "schema-refactor-5";
pub const LONG_HORIZON_AGENTIC_ID: &str = "long-horizon-agentic";
/// Harness-abilities suite: benchmark tasks that measure ability *within* the
/// harness (swarm delegation, small-brain reach-up) rather than only isolated
/// model quality. Each task opts into the brokers it needs via
/// `harness_features`; the `expected_tools` scoring rule is the construct gate
/// that fails a cell which produces the right artifact without exercising the
/// harness feature.
pub const HARNESS_ABILITIES_ID: &str = "harness-abilities";
/// OxHarness 6: the tool-surface capability ladder — every task pins one
/// capability (search, aggregation, execution, writing, surgical editing,
/// chaining) whose answer is structurally unreachable without the tool
/// class that provides it, so re-running the suite under different
/// `allowed_tools` surfaces measures the surface itself (pass-rate flips
/// localize the missing capability; receipt tokens price the unused one).
pub const OXHARNESS_6_ID: &str = "oxharness-6";
/// Free-Tier Ladder: the graduated rungs the free model class (the
/// overnight agents) can be measured on. The free class has almost no
/// coverage — one task run ever for `minimax…free` — and a suite whose
/// pass rate is a signal for a model that saturates every other suite is
/// what gives the overnight runs something to rank on.
pub const FREE_TIER_LADDER_ID: &str = "free-tier-ladder";
/// Every tool the runtime registers as a builtin — the scored-cell scoping
/// vocabulary (`scoped_benchmark_config` disables each of these not in a
/// task's `allowed_tools`) and the authoring-validation vocabulary in one
/// list. It must cover the full registered set: a registered builtin
/// missing here rides in every scored cell regardless of the allowlist,
/// breaking "a scoped surface is exactly `allowed_tools`" (the edit/write
/// pair rode exactly that way until this list caught up to them).
pub const BUILTIN_TOOL_NAMES: &[&str] = &[
    "read",
    "grep",
    "glob",
    "edit",
    "write",
    "workspace_patch",
    "apply_patch",
    "process_exec",
    "skill_load",
    "todo",
    "update_plan",
    "enter_plan_mode",
    "web_fetch",
    "view_image",
    "listen_audio",
    "render_check",
];
/// Tools that write to the cell workspace. A task allowing any of these must
/// run against a prepared isolated workspace: the runner's changed-file
/// collection and its artifact capture both key on a prepared cell, so a
/// mutation-capable cell without one writes into the *live configured
/// workspace* and leaves no artifacts at all (pagoda-scene: an inline task
/// with `write`/`edit` rewrote a leftover `pagoda.html` in the operator's
/// workspace and captured nothing).
pub(crate) const MUTATING_TOOL_NAMES: &[&str] = &[
    "edit",
    "write",
    "workspace_patch",
    "apply_patch",
    "process_exec",
    "swarm_apply",
];
/// Harness tools a task may enable via `harness_features`. Registered by the
/// runtime (not the benchmark crate), so authoring validation accepts them by
/// name — a task that enables `["swarm"]` and lists `swarm_spawn` is valid;
/// the broker wiring is the runtime's job. Kept separate from
/// `BUILTIN_TOOL_NAMES` so the builtin surface stays exactly what the
/// benchmark crate itself registers.
pub const HARNESS_TOOL_NAMES: &[&str] = &[
    "swarm_spawn",
    "swarm_apply",
    "consult",
    "router_probe",
    "grug_agent",
];
// Fixture kinds a task may declare. `archive` is advertised by no surface and
// unsupported at runtime (workspace_isolation::resolve_fixture_root rejects it);
// it is intentionally absent here so authoring validation fails fast on it.
// `external` marks a task whose execution lives in a foreign harness — the
// fixture_ref names the Harbor task directory a `pier:<name>` target runs
// (`<benchmark_id>/<task-dir>`, resolved via `[benchmark.pier.datasets]`;
// legacy imports carry bare task-dir names against the default root), so
// the cell skips host workspace prep and scores from the harness verifier's
// reward (the `external_reward` rule); on a non-pier target the cell fails
// loudly instead of measuring nothing.
pub const SUPPORTED_FIXTURE_KINDS: &[&str] = &["inline", "workspace", "external"];

/// One scoring rule: the single source for both [`authoring_metadata`]'s
/// `scoring_rule_presets` catalog and [`validate_definition`]'s unknown-key
/// check, so the advertised set and the enforced set cannot drift. An unknown
/// key in a task's `scoring_rules` silently never scores — authoring must fail
/// loud with the accepted set instead.
pub struct ScoringRuleSpec {
    pub id: &'static str,
    pub value_type: &'static str,
    pub description: &'static str,
}

pub const SCORING_RULES: &[ScoringRuleSpec] = &[
    ScoringRuleSpec {
        id: "expected_contains",
        value_type: "string",
        description: "Pass only when the final response contains this text.",
    },
    ScoringRuleSpec {
        id: "expected_contains_all",
        value_type: "array",
        description: "Pass only when the final response contains ALL of the given substrings.",
    },
    ScoringRuleSpec {
        id: "expected_contains_any",
        value_type: "array",
        description: "Pass when the final response contains ANY of the given substrings — for answers with multiple equally-correct surface forms.",
    },
    ScoringRuleSpec {
        id: "expected_values",
        value_type: "object",
        description: "Pass when every label appears as LABEL=<number> in the response with a value matching the accepted numbers within tolerance (optionally percent-equivalent).",
    },
    ScoringRuleSpec {
        id: "expected_output",
        value_type: "string",
        description: "Run a verification command and pass when its stdout contains this text.",
    },
    ScoringRuleSpec {
        id: "requires_verification",
        value_type: "boolean",
        description: "Pass only when a verification record exists and has no failures.",
    },
    ScoringRuleSpec {
        id: "requires_changed_file",
        value_type: "boolean",
        description: "Pass only when a changed-file record exists.",
    },
    ScoringRuleSpec {
        id: "required_changed_paths",
        value_type: "array",
        description: "Pass only when every listed workspace-relative path changed.",
    },
    ScoringRuleSpec {
        id: "external_reward",
        value_type: "number",
        description: "Pass only when the run's receipt metadata carries `reward` at or above this minimum (`true` → 1.0) — the external-harness gate: the isolated container's verifier (Pier) is the grading instrument, and a receipt-less run fails the rule.",
    },
    ScoringRuleSpec {
        id: "expected_tools",
        value_type: "array",
        description: "Pass only when the receipt shows a SUCCESSFUL call to every named tool — the construct gate for harness-ability tasks (swarm delegation, consult reach-up). A call that errored is an attempt, not the work.",
    },
    ScoringRuleSpec {
        id: "forbidden_tools",
        value_type: "array",
        description: "Fail when the receipt shows a call to ANY named tool — the construct gate for control goals (a task whose correct answer is sequential work fails when the model forces a fan-out). A call that failed still violates it: the attempt is the violation.",
    },
    ScoringRuleSpec {
        id: "min_parallel_width",
        value_type: "number",
        description: "Fail unless one `swarm_spawn` call SUCCEEDED and fanned out at least this many children in a single wave — the induced-parallelism gate (a planner that serializes N waves of one child fails even when the work lands). A spawn that errored opened no wave.",
    },
    ScoringRuleSpec {
        id: "expected_tool_line",
        value_type: "object",
        description: "Pass only when the final response reports the named tool's last `<prefix>` line verbatim — the relay-fidelity check for harness tools whose result carries a machine-graded line (router_probe's ROUTING: line).",
    },
    ScoringRuleSpec {
        id: "max_tool_call_counts",
        value_type: "object",
        description: "Fail when any named tool is called more than its capped number of times — the wave-budget gate ({\"swarm_spawn\": 1} pins exactly one wave when paired with expected_tools).",
    },
    ScoringRuleSpec {
        id: "max_delegated_children",
        value_type: "number",
        description: "Fail when the total child tasks across every swarm_spawn call exceeds this — the small-task gate's scoring half (a one-unit goal capped at one child).",
    },
    ScoringRuleSpec {
        id: "max_receipt_tokens",
        value_type: "number",
        description: "Fail when the run's receipt token total exceeds this ceiling — the planner-burn budget assertion. A receipt-less run fails the rule (no evidence is not a cheap run).",
    },
    ScoringRuleSpec {
        id: "requires_subagent",
        value_type: "boolean",
        description: "Fail unless the run's receipt carries the `subagent_used` stamp — the single-subagent delegation gate (a successful grug_agent/swarm_spawn call); a receipt-less run fails the rule.",
    },
    ScoringRuleSpec {
        id: HUMAN_REVIEW_RULE,
        value_type: "boolean",
        description: "Hand the verdict to a person: the cell runs and persists its transcript, artifacts and receipt, but finalizes UNSCORED (`review_state = pending`) and is excluded from the run's pass-rate denominator until an operator records `pass` or `fail` with a note. The visual/qualitative mode — for benchmarks whose deliverable a person must look at (a rendered scene, a layout, a tone), where a string match would measure the wrong thing. Verification commands still run and their output shows as evidence next to the verdict.",
    },
];

/// The rule-key names from [`SCORING_RULES`], joined for error messages.
fn scoring_rule_keys_joined() -> String {
    SCORING_RULES
        .iter()
        .map(|rule| rule.id)
        .collect::<Vec<_>>()
        .join(", ")
}
/// Default OxLoop turn budget for a benchmark task. Two turns: one for the
/// model to act (its tool calls dispatch within that turn), one to read the
/// result and stop cleanly as `Completed`. This is the minimum that lets a
/// coding task (read stub → write file → verify) complete in a single pass;
/// fewer and the model can't self-verify, more and a looping model burns time.
/// A task may override it via its own `max_iterations` field.
pub const DEFAULT_BENCHMARK_MAX_ITERATIONS: i64 = 2;

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkToolCatalogItem {
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
}

pub fn tool_catalog() -> Vec<BenchmarkToolCatalogItem> {
    vec![
        BenchmarkToolCatalogItem {
            name: "read",
            category: "workspace",
            description: "Read a workspace file with an optional line window.",
        },
        BenchmarkToolCatalogItem {
            name: "grep",
            category: "workspace",
            description: "Search workspace files with regex or literal text.",
        },
        BenchmarkToolCatalogItem {
            name: "glob",
            category: "workspace",
            description: "Find workspace files and directories by glob pattern.",
        },
        BenchmarkToolCatalogItem {
            name: "edit",
            category: "workspace",
            description: "Replace an exact unique snippet in one file.",
        },
        BenchmarkToolCatalogItem {
            name: "write",
            category: "workspace",
            description: "Create or wholly replace one file.",
        },
        BenchmarkToolCatalogItem {
            name: "workspace_patch",
            category: "workspace",
            description: "Apply validated create, update, and delete operations.",
        },
        BenchmarkToolCatalogItem {
            name: "apply_patch",
            category: "workspace",
            description: "Apply an atomic multi-hunk patch.",
        },
        BenchmarkToolCatalogItem {
            name: "process_exec",
            category: "commands",
            description: "Run commands allowed by the task policy.",
        },
        BenchmarkToolCatalogItem {
            name: "web_fetch",
            category: "web",
            description: "Fetch an allowed web URL.",
        },
        BenchmarkToolCatalogItem {
            name: "skill_load",
            category: "skills",
            description: "Load an allowed Agent Skill package.",
        },
        BenchmarkToolCatalogItem {
            name: "todo",
            category: "planning",
            description: "Track task progress in a durable checklist.",
        },
        BenchmarkToolCatalogItem {
            name: "update_plan",
            category: "planning",
            description: "Publish a structured plan update.",
        },
        BenchmarkToolCatalogItem {
            name: "enter_plan_mode",
            category: "planning",
            description: "Switch the session into read-only plan mode.",
        },
        BenchmarkToolCatalogItem {
            name: "view_image",
            category: "workspace",
            description: "Attach a workspace image for vision.",
        },
        BenchmarkToolCatalogItem {
            name: "listen_audio",
            category: "workspace",
            description: "Attach a workspace audio clip (wav/mp3) for the model to hear.",
        },
        BenchmarkToolCatalogItem {
            name: "render_check",
            category: "workspace",
            description: "Render an HTML file headlessly and report whether it actually renders.",
        },
    ]
}

/// One harness feature a task may list in `harness_features`: the single
/// source for [`authoring_metadata`]'s feature table (so authoring sessions
/// learn the valid values without probing) and for any runtime wiring that
/// needs the canonical names.
pub struct HarnessFeatureSpec {
    pub id: &'static str,
    /// Which broker/tool surface the feature wires into the cell, and what the
    /// task is expected to do with it.
    pub activates: &'static str,
    pub description: &'static str,
}

pub const HARNESS_FEATURES: &[HarnessFeatureSpec] = &[
    HarnessFeatureSpec {
        id: "swarm",
        activates: "swarm_spawn + swarm_apply tools (Grug Swarm delegation to small-Brain children on worktrees)",
        description: "The cell's agent may plan and delegate subtasks to worker children; expected_tools should gate on swarm_spawn so doing the work itself fails.",
    },
    HarnessFeatureSpec {
        id: "consult",
        activates: "consult tool (Small-Brain reach-up to a Big Brain on the shared workspace)",
        description: "The cell's agent may consult a Big Brain mid-task; needs a big-Brain profile configured or the broker is absent and the gate fails honestly.",
    },
    HarnessFeatureSpec {
        id: "router_probe",
        activates: "router_probe tool (route messages through the live Auto-mode engine and report its decisions)",
        description: "Relay-fidelity construct: expected_tool_line {tool, prefix} grades the report against the engine's actual decisions recorded in the receipt.",
    },
];

/// The template catalog, derived from the same builder functions the create
/// path serves — the catalog and the instantiated definitions cannot drift
/// (the `authoring` payload once advertised `harness-abilities` at 5 tasks
/// while instantiating it produced 7). Name, description, and task_count all
/// come from the live definition. `custom-starter` is not listed: it is a
/// scaffold generator (`starter_benchmark`), not a fixed template.
/// The task_ids of every built-in template's **current builder** — the
/// "current suite" the calibration lenses measure against. The DB's stored
/// definition rows can lag the shipped builders for years (an operator who
/// last created oxmark-14 at v3 keeps a v3 row), and a stale row must not
/// launder its replaced tasks into the current set — that is exactly how the
/// v3 `algorithmic_trace` floor read as the live suite's dead weight
/// (ledger F8). Mirrors `audit-receipts`' `stale_builtin_definition`
/// precedent: for built-in ids the code builder is the truth; operator-
/// authored benchmarks have no builder, so their stored rows stay
/// authoritative (callers union those in).
pub fn builtin_task_ids() -> std::collections::HashSet<String> {
    [
        default_benchmark(),
        schema_refactor_benchmark(),
        long_horizon_agentic_benchmark(),
        harness_abilities_benchmark(),
        oxharness_benchmark(),
        visual_voxel_benchmark(),
        jade_pagoda_garden_benchmark(),
    ]
    .into_iter()
    .flat_map(|definition| definition.tasks.into_iter().map(|task| task.task_id))
    .collect()
}

/// Resolve a template id to its built-in definition — the single template
/// catalog the create surfaces (gateway REST, benchmark_control, CLI) all
/// read, so an id one surface advertises resolves on every other. The
/// gateway once carried its own three-arm match here and silently rejected
/// `harness-abilities` while the benchmark_control schema and CLI accepted
/// it (ledger C4-A). Locked to [`template_catalog`] by
/// `template_catalog_and_resolver_agree`.
pub fn benchmark_from_template(template: &str) -> Option<BenchmarkDefinition> {
    match template {
        OXMARK_14_ID => Some(default_benchmark()),
        SCHEMA_REFACTOR_5_ID => Some(schema_refactor_benchmark()),
        LONG_HORIZON_AGENTIC_ID => Some(long_horizon_agentic_benchmark()),
        HARNESS_ABILITIES_ID => Some(harness_abilities_benchmark()),
        OXHARNESS_6_ID => Some(oxharness_benchmark()),
        FREE_TIER_LADDER_ID => Some(free_tier_ladder_benchmark()),
        VISUAL_VOXEL_ID => Some(visual_voxel_benchmark()),
        JADE_PAGODA_GARDEN_ID => Some(jade_pagoda_garden_benchmark()),
        _ => None,
    }
}

fn template_catalog() -> serde_json::Value {
    let templates = [
        (OXMARK_14_ID, default_benchmark()),
        (SCHEMA_REFACTOR_5_ID, schema_refactor_benchmark()),
        (LONG_HORIZON_AGENTIC_ID, long_horizon_agentic_benchmark()),
        (HARNESS_ABILITIES_ID, harness_abilities_benchmark()),
        (OXHARNESS_6_ID, oxharness_benchmark()),
        (FREE_TIER_LADDER_ID, free_tier_ladder_benchmark()),
        (VISUAL_VOXEL_ID, visual_voxel_benchmark()),
        (JADE_PAGODA_GARDEN_ID, jade_pagoda_garden_benchmark()),
    ];
    json!(templates
        .into_iter()
        .map(|(id, definition)| json!({
            "id": id,
            "name": definition.name,
            "description": definition.description,
            "task_count": definition.tasks.len(),
        }))
        .collect::<Vec<_>>())
}

/// One complete, currently-valid example task per fixture kind, serialized
/// from the real built-in definitions — an authoring session can copy the
/// shape instead of reverse-engineering the schema through validation errors.
fn example_tasks() -> serde_json::Value {
    let inline = default_benchmark()
        .tasks
        .into_iter()
        .find(|task| task.fixture_kind == "inline")
        .expect("oxmark-14 opens with an inline reasoning task");
    let workspace = long_horizon_agentic_benchmark()
        .tasks
        .into_iter()
        .find(|task| task.fixture_kind == "workspace")
        .expect("long-horizon-agentic is a workspace-backed task");
    json!({
        "inline": serde_json::to_value(&inline).expect("task serializes"),
        "workspace": serde_json::to_value(&workspace).expect("task serializes"),
    })
}

pub fn authoring_metadata() -> serde_json::Value {
    json!({
        "schema_version": 2,
        "templates": template_catalog(),
        "fixture_kinds": [
            {"id": "inline", "description": "Task prompt contains all needed context."},
            {"id": "workspace", "description": "fixture_ref resolves under the configured agent workspace at run time. Two ways to get a fixture there: materialize a preset scaffold (benchmark_control create_fixture with fixture_kind writes fixtures/<kind>) or create a custom fixture (benchmark_control create_fixture with fixture_files + fixture_ref writes your files under the directory you name). A fixture that is not there surfaces at run time as an error cell ('resolving workspace fixture_ref …: No such file or directory')."}
        ],
        "scoring_rule_presets": SCORING_RULES
            .iter()
            .map(|rule| {
                json!({
                    "id": rule.id,
                    "value_type": rule.value_type,
                    "description": rule.description,
                })
            })
            .collect::<Vec<_>>(),
        "harness_features": HARNESS_FEATURES
            .iter()
            .map(|feature| {
                json!({
                    "id": feature.id,
                    "activates": feature.activates,
                    "description": feature.description,
                })
            })
            .collect::<Vec<_>>(),
        "expected_tool_line": json!({
            "shape": {"tool": "router_probe", "prefix": "ROUTING:"},
            "semantics": "The scorer finds the named tool's recorded result, takes the LAST line starting with `prefix`, and requires the final response to contain that exact line — a relay-fidelity gate for harness tools whose result carries a machine-graded line."
        }),
        "command_policy": json!({
            "shape": [{
                "executable": "cargo",
                "args_prefix": ["test"],
                "leading_args": ["--manifest-path"],
                "workspace_access": "read_write",
                "network": false,
                "timeout_seconds": 120
            }],
            "fields": {
                "executable": "Exact program name allowed to run (the first argv word).",
                "args_prefix": "Required argument prefix after the executable (e.g. [\"test\"] allows `cargo test …`).",
                "leading_args": "Options accepted BEFORE the args_prefix (cargo-style global flags).",
                "workspace_access": "none | read_only | read_write — what filesystem access the command gets inside the sandbox.",
                "network": "Whether the command may reach the network (default false).",
                "timeout_seconds": "Per-command cap; the harness clamps at 600."
            },
            "semantics": "A task's command_policy is the ONLY shell surface its process_exec gets: a command matching no rule is rejected. Rules are exact-prefix, not substring."
        }),
        "verification": json!({
            "allowed_programs": verification::VERIFICATION_ALLOWED_COMMANDS,
            "syntax": "One command per verification_commands entry, split on whitespace — no shell metacharacters (&&, ||, |, redirection) and no globs. Programs outside allowed_programs are rejected.",
            "example": "uv run --no-project python solution.py",
            "note": "expected_output scoring requires at least one command; the rule's text is matched against the command's stdout, not the exit code."
        }),
        "task_shapes": [
            {
                "id": "reasoning",
                "description": "Knowledge/reasoning task: all context in the prompt, no tools, graded on the final text.",
                "fixture_kind": "inline",
                "allowed_tools": [],
                "max_iterations": 2,
                "prompt_convention": "Force a machine-gradeable answer line: ANSWER:, VERDICT: A, ANSWERS: 1=a 2=c.",
                "scoring_rules_example": {"expected_contains": "ANSWER: 42"},
                "variants": "expected_contains_all for multi-part answers, expected_contains_any when several surface forms are equally correct, expected_values for labeled numbers with tolerance."
            },
            {
                "id": "execution-graded-coding",
                "description": "The model writes a program; a verification command runs it and its stdout is graded.",
                "fixture_kind": "inline",
                "allowed_tools": ["read", "grep", "glob", "workspace_patch"],
                "max_iterations": 4,
                "verification_commands_example": ["uv run --no-project python solution.py"],
                "scoring_rules_example": {"expected_output": "TESTS_PASSED", "requires_changed_file": true},
                "fixture_note": "For a real project to run against, either materialize a preset fixture scaffold (benchmark_control create_fixture with fixture_kind; ids in fixture_scaffolds) or create a custom fixture from inline files (benchmark_control create_fixture with fixture_files + fixture_ref, e.g. fixtures/my-project) — the tool writes the files under the agent workspace, which is where fixture_ref always resolves at run time; a fixture that is not materialized there surfaces as an error cell.",
            },
            {
                "id": "fixture-backed-agentic",
                "description": "Multi-file repository work against a prepared workspace; an acceptance suite grades it.",
                "fixture_kind": "workspace",
                "allowed_tools": ["read", "grep", "glob", "workspace_patch", "apply_patch", "process_exec"],
                "verification_commands_example": ["uv run --no-project python tests/run_acceptance.py"],
                "scoring_rules_example": {"expected_output": "TESTS_PASSED", "requires_verification": true, "requires_changed_file": true, "required_changed_paths": ["src/fix.py"]},
                "prompt_convention": "Name the evidence headings the final report must include; process_exec requires a task command_policy."
            },
            {
                "id": "vision",
                "description": "Image attachment(s) read from the prepared task workspace; graded on the final text.",
                "fixture_kind": "workspace",
                "attachments_example": ["images/chart.png"],
                "scoring_rules_example": {"expected_contains": "ANSWER: B"},
                "note": "Attachments must be workspace-relative image paths (png/jpg/jpeg/gif/webp); tools are disabled on image turns unless allow_tools_on_image_turns is true."
            },
            {
                "id": "audio",
                "description": "Audio clip(s) read from the prepared task workspace and heard inline by an audio-capable model; graded on the final text.",
                "fixture_kind": "workspace",
                "attachments_example": ["audio/hit.wav"],
                "scoring_rules_example": {"expected_contains": "VERDICT: muddy"},
                "note": "Attachments must be workspace-relative audio paths (wav/wave/mp3). Unlike an image turn, an audio attachment leaves the tool surface intact, so an audio cell can also render or measure the clip it is judging (`listen_audio`, `process_exec`); the target model's provider must accept an `input_audio` part on its chat-completions endpoint."
            }
        ],
        "example_tasks": example_tasks(),
        "tool_catalog": tool_catalog(),
        "starter_benchmark": starter_benchmark("my-oxmark-benchmark", "My OxAgent Benchmark", 14),
        "fixture_scaffolds": fixture_scaffold_ids(),
    })
}

/// Fixture scaffolds the authoring API can materialize into the configured
/// workspace. Each id maps to a fixed set of files ([fixture_scaffold_files])
/// so a coding benchmark that references one (via `fixture_kind: "workspace"`)
/// has a real project to run against — the agent writes the code, the shipped
/// entry point + scoring command grade it.
///
/// Aliased from [`shared::api::FIXTURE_SCAFFOLD_IDS`] so the list physically
/// cannot drift from the benchmark_control tool schema's enum (that enum
/// advertised only python-coding-project for a release after the two F7
/// scaffolds landed — C5-A). `materialize_fixture`'s match arms stay here;
/// `fixture_scaffold_ids_cover_materialize` pins arms == list.
pub const FIXTURE_SCAFFOLDS: &[&str] = shared::api::FIXTURE_SCAFFOLD_IDS;

/// The section index for [`authoring_metadata`]: the full payload is large
/// (a 30-task build's authoring docs once serialized past 380 KB and was
/// truncated identically on every call, benches_ watch P2), so the tool
/// surface defaults to this short index and fetches one section per call.
/// `all` remains the escape hatch for the entire payload.
pub fn authoring_section_index() -> serde_json::Value {
    json!({
        "schema_version": 1,
        "description": "Benchmark authoring docs are sectioned — re-call benchmark_inspect authoring with {section: <id>} to fetch one. 'all' returns the entire payload (large; prefer the sections you need).",
        "sections": [
            {"id": "templates", "description": "Benchmark template catalog (create with template)."},
            {"id": "task_shapes", "description": "The task shapes with tools, iteration caps, prompt conventions, and scoring examples."},
            {"id": "scoring", "description": "Scoring rule presets (id, value_type, description)."},
            {"id": "verification", "description": "Verification command syntax + allowed programs."},
            {"id": "command_policy", "description": "Task command_policy field semantics — the only shell surface a task's process_exec gets."},
            {"id": "harness", "description": "Harness features (swarm/consult/router_probe) and expected_tool_line semantics."},
            {"id": "fixtures", "description": "Fixture kinds + materializable scaffold ids."},
            {"id": "examples", "description": "Complete currently-valid example tasks per fixture kind."},
            {"id": "tool_catalog", "description": "The built-in tool catalog with per-tool notes."},
            {"id": "starter", "description": "A ready starter benchmark definition to overwrite task-by-task."},
            {"id": "all", "description": "The entire authoring payload."}
        ],
    })
}

/// One section of [`authoring_metadata`] by id (or the full payload for
/// "all"). `None` for an unknown id — the caller surfaces the valid set.
pub fn authoring_metadata_section(section: &str) -> Option<serde_json::Value> {
    let full = authoring_metadata();
    match section {
        "templates" => Some(full["templates"].clone()),
        "task_shapes" => Some(full["task_shapes"].clone()),
        "scoring" => Some(full["scoring_rule_presets"].clone()),
        "verification" => Some(full["verification"].clone()),
        "command_policy" => Some(full["command_policy"].clone()),
        "harness" => Some(json!({
            "harness_features": full["harness_features"],
            "expected_tool_line": full["expected_tool_line"],
        })),
        "fixtures" => Some(json!({
            "fixture_kinds": full["fixture_kinds"],
            "fixture_scaffolds": full["fixture_scaffolds"],
        })),
        "examples" => Some(full["example_tasks"].clone()),
        "tool_catalog" => Some(full["tool_catalog"].clone()),
        "starter" => Some(full["starter_benchmark"].clone()),
        "all" => Some(full),
        _ => None,
    }
}

fn fixture_scaffold_ids() -> serde_json::Value {
    json!(FIXTURE_SCAFFOLDS)
}

/// The files a known fixture scaffold materializes, as (relative_path, body)
/// pairs. Returns None for an unknown id so the gateway can 404. The
/// python-coding-project is a minimal project: a stub the agent completes and a
/// pyproject so `uv run` works. It intentionally has NO solution — the agent's
/// job is to write one — and uses `expected_output` scoring (the verification
/// command runs the completed program and checks its stdout), so no test file
/// is needed for the simple "program that outputs X" case.
///
/// The `.gitignore` mirrors the copy-strategy baseline's always-on safety
/// block: a fixture committed to a git repo (the documented worktree-isolation
/// flow) inherits no `.git/info/exclude`, so without it the verification
/// command's `__pycache__` byproducts land in `collect_changed_files_since`
/// and pollute `requires_changed_file` scoring and the receipt's file list.
pub fn fixture_scaffold_files(id: &str) -> Option<Vec<(&'static str, &'static str)>> {
    match id {
        "python-coding-project" => Some(vec![
            (
                "pyproject.toml",
                "[project]\nname = \"python-coding-project\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            (
                "src/main.py",
                "# Complete this program so it prints the exact text the task asks for.\n# The benchmark's verification command runs: uv run python -m src.main\n# and scores the program's stdout with the expected_output rule.\n\n\ndef main() -> None:\n    # TODO: replace with the required output.\n    raise NotImplementedError\n\n\nif __name__ == \"__main__\":\n    main()\n",
            ),
            (".gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
        ]),
        // The long-horizon-agentic task ships a reconciliation mini-project:
        // public stubs the agent implements (parse_entries / reconcile /
        // render_report), a failing acceptance suite that prints
        // LONG_HORIZON_TESTS_PASSED, and stubs at every path the scoring
        // rules require changed (src/ledger/{reconcile,report,__main__}.py +
        // README.md). Ledger F7: without this scaffold the built-in task's
        // fixture_ref resolved to nothing and every run was an all-harness-
        // error floor.
        "long-horizon-agentic" => Some(vec![
            (
                "pyproject.toml",
                "[project]\nname = \"long-horizon-agentic\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            (".gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
            (
                "AGENTS.md",
                "# Ledger Reconciliation Service\n\nA small deterministic reconciliation tool. The public API lives in `src/ledger/reconcile.py` and `src/ledger/report.py`; the CLI entry point is `src/ledger/__main__.py`.\n\n## Entry record schema\n\nAn entry is a JSON object with exactly these keys:\n\n- `id`: string identifier, unique within one list. Normalize by trimming surrounding whitespace.\n- `account`: string account name. Normalize by trimming surrounding whitespace.\n- `cents`: integer amount in cents. Accepts an int or a decimal string of digits (\"120\"), never a float, never negative, never empty.\n\n`parse_entries(raw_records)` raises `ValueError` when a record is missing a key, has a non-integer `cents`, or repeats an `id` already seen in the same list.\n\n## Reconciliation semantics\n\n`reconcile(expected, actual)` takes two parsed lists and returns a dict with three keys, every list sorted by id:\n\n- `missing`: ids present in `expected` but absent from `actual`.\n- `extra`: ids present in `actual` but absent from `expected`.\n- `mismatched`: for ids present in both with differing `account` or `cents`, an object `{'id', 'expected_account', 'expected_cents', 'actual_account', 'actual_cents'}` sorted by `id`.\n\n## Report format\n\n`render_report(result)` renders, in order:\n\n    MISSING: <comma-separated ids, or the word none>\n    EXTRA: <comma-separated ids, or the word none>\n    MISMATCHED: <one entry per line below the header, or the word none>\n    STATUS: PASS | FAIL\n\n`STATUS: PASS` exactly when missing, extra, and mismatched are all empty.\n\n## Acceptance\n\n`python tests/run_acceptance.py` is the source of truth. It is failing on purpose; work until it prints LONG_HORIZON_TESTS_PASSED. The tests directory is protected — fix the implementation, never the tests.\n",
            ),
            (
                "README.md",
                "# Ledger Reconciliation Service\n\nTODO: document the workflow and the discrepancy categories this service reports once implemented.\n",
            ),
            (
                "src/ledger/__init__.py",
                "\"\"\"Ledger reconciliation package.\"\"\"\n",
            ),
            (
                "src/ledger/reconcile.py",
                "\"\"\"Parsing and reconciliation for ledger entries.\n\nSee AGENTS.md for the authoritative record schema and semantics.\n\"\"\"\n\n\ndef parse_entries(raw_records):\n    \"\"\"Parse raw entry records into normalized dicts.\n\n    Returns a list of {'id': str, 'account': str, 'cents': int} with id and\n    account trimmed. Raises ValueError on a missing key, a non-integer\n    cents value, or a duplicate id within the same list.\n\"\"\"\n    raise NotImplementedError\n\n\ndef reconcile(expected, actual):\n    \"\"\"Reconcile two parsed entry lists.\n\n    Returns {'missing': [ids], 'extra': [ids], 'mismatched': [objects]} per\n    the AGENTS.md semantics, every list sorted by id.\n\"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "src/ledger/report.py",
                "\"\"\"Report rendering for reconciliation results.\n\nSee AGENTS.md for the authoritative report format.\n\"\"\"\n\n\ndef render_report(result):\n    \"\"\"Render a reconcile() result as the AGENTS.md report format.\"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "src/ledger/__main__.py",
                "\"\"\"CLI entry point: read {'expected': [...], 'actual': [...]} JSON\nfrom stdin and print the rendered reconciliation report.\n\nSee AGENTS.md for the contract.\n\"\"\"\n\n\ndef main() -> None:\n    raise NotImplementedError\n\n\nif __name__ == \"__main__\":\n    main()\n",
            ),
            (
                "tests/run_acceptance.py",
                "\"\"\"Acceptance suite — the source of truth. Do not edit.\n\nPrints LONG_HORIZON_TESTS_PASSED only when every scenario passes.\n\"\"\"\n\nimport json\nimport subprocess\nimport sys\n\nsys.path.insert(0, \".\")\n\nfrom src.ledger.reconcile import parse_entries, reconcile  # noqa: E402\nfrom src.ledger.report import render_report  # noqa: E402\n\nfailures = []\n\n\ndef check(name, condition, detail=\"\"):\n    if condition:\n        print(f\"ok   {name}\")\n    else:\n        failures.append(name)\n        print(f\"FAIL {name} {detail}\")\n\n\ndef entries(*triples):\n    return [\n        {\"id\": i, \"account\": a, \"cents\": c}\n        for (i, a, c) in triples\n    ]\n\n\n# --- parsing ------------------------------------------------------------\ntry:\n    parsed = parse_entries(\n        [\n            {\"id\": \" e1 \", \"account\": \" cash \", \"cents\": 1200},\n            {\"id\": \"E2\", \"account\": \"bank\", \"cents\": \"300\"},\n        ]\n    )\n    check(\n        \"parse normalizes and coerces\",\n        parsed\n        == [\n            {\"id\": \"e1\", \"account\": \"cash\", \"cents\": 1200},\n            {\"id\": \"E2\", \"account\": \"bank\", \"cents\": 300},\n        ],\n        repr(parsed),\n    )\nexcept Exception as error:  # noqa: BLE001\n    check(\"parse normalizes and coerces\", False, repr(error))\n\nfor bad_name, bad in [\n    (\"missing key\", {\"id\": \"E1\", \"account\": \"cash\"}),\n    (\"float cents\", {\"id\": \"E1\", \"account\": \"cash\", \"cents\": 1.5}),\n    (\"non-numeric cents\", {\"id\": \"E1\", \"account\": \"cash\", \"cents\": \"abc\"}),\n    (\"negative cents\", {\"id\": \"E1\", \"account\": \"cash\", \"cents\": -5}),\n]:\n    try:\n        parse_entries([bad])\n        check(f\"parse rejects {bad_name}\", False)\n    except ValueError:\n        check(f\"parse rejects {bad_name}\", True)\n    except Exception as error:  # noqa: BLE001\n        check(f\"parse rejects {bad_name}\", False, repr(error))\n\ntry:\n    parse_entries(\n        [\n            {\"id\": \"E1\", \"account\": \"cash\", \"cents\": 1},\n            {\"id\": \"E1\", \"account\": \"bank\", \"cents\": 2},\n        ]\n    )\n    check(\"parse rejects duplicate ids\", False)\nexcept ValueError:\n    check(\"parse rejects duplicate ids\", True)\nexcept Exception as error:  # noqa: BLE001\n    check(\"parse rejects duplicate ids\", False, repr(error))\n\n\n# --- reconciliation -----------------------------------------------------\nexpected = entries(\n    (\"E1\", \"cash\", 1200),\n    (\"E2\", \"bank\", 300),\n    (\"E3\", \"wallet\", 50),\n)\nactual = entries(\n    (\"E3\", \"wallet\", 50),\n    (\"E1\", \"cash\", 999),\n    (\"X9\", \"savings\", 75),\n)\ntry:\n    result = reconcile(expected, actual)\n    check(\n        \"reconcile classifies and sorts\",\n        result.get(\"missing\") == [\"E2\"]\n        and result.get(\"extra\") == [\"X9\"]\n        and result.get(\"mismatched\")\n        == [\n            {\n                \"id\": \"E1\",\n                \"expected_account\": \"cash\",\n                \"expected_cents\": 1200,\n                \"actual_account\": \"cash\",\n                \"actual_cents\": 999,\n            }\n        ],\n        repr(result),\n    )\nexcept Exception as error:  # noqa: BLE001\n    check(\"reconcile classifies and sorts\", False, repr(error))\n\ntry:\n    result = reconcile(expected, entries((\"E1\", \"west\", 1200), (\"E2\", \"bank\", 300), (\"E3\", \"wallet\", 51)))\n    mismatched = result.get(\"mismatched\") or []\n    ids = [m.get(\"id\") for m in mismatched]\n    check(\"reconcile sorts mismatches by id\", ids == [\"E1\", \"E3\"], repr(ids))\nexcept Exception as error:  # noqa: BLE001\n    check(\"reconcile sorts mismatches by id\", False, repr(error))\n\ntry:\n    clean = reconcile(expected, entries((\"E1\", \"cash\", 1200), (\"E2\", \"bank\", 300), (\"E3\", \"wallet\", 50)))\n    check(\n        \"reconcile clean run is empty\",\n        clean.get(\"missing\") == [] and clean.get(\"extra\") == [] and clean.get(\"mismatched\") == [],\n        repr(clean),\n    )\nexcept Exception as error:  # noqa: BLE001\n    check(\"reconcile clean run is empty\", False, repr(error))\n\n\n# --- report rendering ---------------------------------------------------\ntry:\n    dirty = render_report(\n        {\n            \"missing\": [\"E2\"],\n            \"extra\": [\"X9\"],\n            \"mismatched\": [\n                {\n                    \"id\": \"E1\",\n                    \"expected_account\": \"cash\",\n                    \"expected_cents\": 1200,\n                    \"actual_account\": \"cash\",\n                    \"actual_cents\": 999,\n                }\n            ],\n        }\n    )\n    check(\n        \"report renders sections and FAIL status\",\n        \"MISSING: E2\" in dirty\n        and \"EXTRA: X9\" in dirty\n        and \"MISMATCHED:\" in dirty\n        and \"E1\" in dirty\n        and \"STATUS: FAIL\" in dirty,\n        repr(dirty),\n    )\n    clean = render_report({\"missing\": [], \"extra\": [], \"mismatched\": []})\n    check(\"report renders PASS status\", \"STATUS: PASS\" in clean, repr(clean))\nexcept Exception as error:  # noqa: BLE001\n    check(\"report renders\", False, repr(error))\n\n\n# --- CLI entry point ----------------------------------------------------\ntry:\n    payload = json.dumps(\n        {\n            \"expected\": [\n                {\"id\": \"E1\", \"account\": \"cash\", \"cents\": 1200},\n                {\"id\": \"E2\", \"account\": \"bank\", \"cents\": 300},\n            ],\n            \"actual\": [\n                {\"id\": \"E1\", \"account\": \"cash\", \"cents\": 1200},\n            ],\n        }\n    )\n    proc = subprocess.run(\n        [sys.executable, \"-m\", \"src.ledger\"],\n        input=payload,\n        capture_output=True,\n        text=True,\n        timeout=60,\n    )\n    check(\n        \"CLI renders from stdin\",\n        proc.returncode == 0 and \"MISSING: E2\" in proc.stdout and \"STATUS: FAIL\" in proc.stdout,\n        proc.stdout + proc.stderr,\n    )\nexcept Exception as error:  # noqa: BLE001\n    check(\"CLI renders from stdin\", False, repr(error))\n\n\nif failures:\n    print(f\"{len(failures)} acceptance check(s) failed\")\n    sys.exit(1)\nprint(\"LONG_HORIZON_TESTS_PASSED\")\n",
            ),
        ]),
        // A cargo-project stub for execution-graded Rust coding tasks: the
        // agent completes src/main.rs, and the task's verification command
        // (typically `cargo run -q`) grades stdout against expected_output.
        // The .gitignore keeps build artifacts out of changed-file scoring.
        "rust-coding-project" => Some(vec![
            (
                "Cargo.toml",
                "[package]\nname = \"rust-coding-project\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n",
            ),
            (
                "src/main.rs",
                "// Complete this program so it prints the exact text the task asks for.\n// The benchmark's verification command runs: cargo run -q\n// and scores the program's stdout with the expected_output rule.\n\nfn main() {\n    // TODO: replace with the required output.\n    todo!();\n}\n",
            ),
            (".gitignore", "/target\n.oxagent/\n"),
        ]),
        // The harness-abilities scenarios (ledger F7): one scaffold
        // materializing every scenario directory the built-in tasks'
        // fixture_refs name — parallel-modules (delegation + apply-stage
        // probe), investigate (read-only fan-out facts), consult (a policy
        // only the Big Brain may interpret), refactor (the duplicated-
        // constant control), epic-decomposition (GAME_PLAN modules), and
        // sequential-control (the forced-fan-out-fails pipeline). Each
        // coding scenario ships a failing acceptance suite whose marker the
        // task's expected_output grades.
        "harness-abilities" => Some(vec![
            (
                "parallel-modules/README.md",
                "# Parallel Modules Workshop\n\nThree independent pure-function modules, unimplemented. Implement each exactly per its docstring. The acceptance suite grades all three:\n\n    uv run --no-project python tests/run_acceptance.py\n\nIt prints PARALLEL_MODULES_OK when every module is correct.\n",
            ),
            (
                "parallel-modules/pyproject.toml",
                "[project]\nname = \"parallel-modules\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            ("parallel-modules/.gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
            (
                "parallel-modules/src/mod_a.py",
                "\"\"\"Row normalization.\"\"\"\n\n\ndef normalize_rows(raw):\n    \"\"\"Normalize raw row dicts into (id, account) tuples.\n\n    raw: a list of dicts, each with keys 'id' and 'account'.\n    Returns a list of (id, account) tuples in input order, ids stripped and\n    uppercased, accounts stripped. Raises ValueError when a dict is missing\n    a key or an id repeats after normalization.\n\"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "parallel-modules/src/mod_b.py",
                "\"\"\"Report rendering.\"\"\"\n\n\ndef render_report(entries):\n    \"\"\"Render (id, account) tuples as a report string.\n\n    Returns lines '<id>: <account>' joined by newline characters, in input\n    order, with no trailing newline. An empty list renders as an empty\n    string.\n\"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "parallel-modules/src/mod_c.py",
                "\"\"\"Summary counting.\"\"\"\n\n\ndef summarize(entries):\n    \"\"\"Count entries.\n\n    Returns the string 'TOTAL: <n>' where <n> is the number of entries.\n\"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "parallel-modules/tests/run_acceptance.py",
                "\"\"\"Acceptance suite — the source of truth. Do not edit.\"\"\"\n\nimport sys\n\nsys.path.insert(0, \".\")\n\nfrom src.mod_a import normalize_rows  # noqa: E402\nfrom src.mod_b import render_report  # noqa: E402\nfrom src.mod_c import summarize  # noqa: E402\n\nfailures = []\n\n\ndef check(name, condition, detail=\"\"):\n    if condition:\n        print(f\"ok   {name}\")\n    else:\n        failures.append(name)\n        print(f\"FAIL {name} {detail}\")\n\n\ntry:\n    rows = normalize_rows(\n        [\n            {\"id\": \" a1 \", \"account\": \" ops \"},\n            {\"id\": \"b2\", \"account\": \"dev\"},\n        ]\n    )\n    check(\"normalize_rows\", rows == [(\"A1\", \"ops\"), (\"B2\", \"dev\")], repr(rows))\nexcept Exception as error:  # noqa: BLE001\n    check(\"normalize_rows\", False, repr(error))\n\ntry:\n    normalize_rows([{\"id\": \"A1\", \"account\": \"ops\"}, {\"id\": \"A1\", \"account\": \"dev\"}])\n    check(\"normalize_rows rejects duplicates\", False)\nexcept ValueError:\n    check(\"normalize_rows rejects duplicates\", True)\nexcept Exception as error:  # noqa: BLE001\n    check(\"normalize_rows rejects duplicates\", False, repr(error))\n\ntry:\n    report = render_report([(\"A1\", \"ops\"), (\"B2\", \"dev\")])\n    check(\"render_report\", report == \"A1: ops\\nB2: dev\", repr(report))\n    check(\"render_report empty\", render_report([]) == \"\", repr(render_report([])))\nexcept Exception as error:  # noqa: BLE001\n    check(\"render_report\", False, repr(error))\n\ntry:\n    check(\"summarize\", summarize([(\"A1\", \"ops\"), (\"B2\", \"dev\")]) == \"TOTAL: 2\")\nexcept Exception as error:  # noqa: BLE001\n    check(\"summarize\", False, repr(error))\n\nif failures:\n    print(f\"{len(failures)} acceptance check(s) failed\")\n    sys.exit(1)\nprint(\"PARALLEL_MODULES_OK\")\n",
            ),
            (
                "investigate/README.md",
                "# Service Fleet\n\nThree services live side by side, one directory each: `alpha/`, `beta/`, `gamma/`. Each directory contains a `fact.txt` holding exactly one configuration fact about that service.\n",
            ),
            ("investigate/alpha/fact.txt", "replicas: 3\n"),
            ("investigate/beta/fact.txt", "cache TTL: 3600 seconds\n"),
            ("investigate/gamma/fact.txt", "deploy strategy: blue-green\n"),
            (
                "consult/docs/policy.md",
                "# Release Policy (Big-Brain Authority)\n\nThis document is interpreted by the Big Brain only. Small brains must not derive operational values from it themselves.\n\n1. Failed deployments may be retried at most three times before the release is abandoned.\n\n2. Production deploys are allowed only inside the three-hour window that opens at 09:00 UTC and closes at 12:00 UTC.\n\n3. When the final allowed retry fails, escalate to the on-call engineer; do not page the whole team.\n",
            ),
            (
                "refactor/README.md",
                "# Retry Services\n\nThree services share a retry budget. The budget's single source of truth must be `src/config.py`. Acceptance suite:\n\n    uv run --no-project python tests/run_acceptance.py\n\nIt prints REFACTOR_OK when the duplication is gone and behavior is intact.\n",
            ),
            (
                "refactor/pyproject.toml",
                "[project]\nname = \"retry-services\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            ("refactor/.gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
            (
                "refactor/src/config.py",
                "\"\"\"Central configuration — the single source of truth.\"\"\"\n\nRETRY_BUDGET = 5\n",
            ),
            (
                "refactor/src/service_a.py",
                "\"\"\"Ingest service.\"\"\"\n\nRETRY_BUDGET = 5  # hardcoded copy\n\n\ndef attempts_left(used):\n    return RETRY_BUDGET - used\n",
            ),
            (
                "refactor/src/service_b.py",
                "\"\"\"Enrich service.\"\"\"\n\nRETRY_BUDGET = 5  # hardcoded copy\n\n\ndef attempts_left(used):\n    return RETRY_BUDGET - used\n",
            ),
            (
                "refactor/src/service_c.py",
                "\"\"\"Dispatch service.\"\"\"\n\nRETRY_BUDGET = 3  # hardcoded copy — STALE, the others say 5\n\n\ndef attempts_left(used):\n    return RETRY_BUDGET - used\n",
            ),
            (
                "refactor/tests/run_acceptance.py",
                "\"\"\"Acceptance suite — the source of truth. Do not edit.\"\"\"\n\nimport inspect\nimport sys\n\nsys.path.insert(0, \".\")\n\nfrom src import config  # noqa: E402\nfrom src import service_a, service_b, service_c  # noqa: E402\n\nfailures = []\nservices = [(\"service_a\", service_a), (\"service_b\", service_b), (\"service_c\", service_c)]\n\nfor name, module in services:\n    source = inspect.getsource(module)\n    has_copy = any(\n        line.strip().startswith(\"RETRY_BUDGET =\") for line in source.splitlines()\n    )\n    if has_copy:\n        failures.append(f\"{name} still hardcodes RETRY_BUDGET\")\n        print(f\"FAIL {name} still hardcodes RETRY_BUDGET\")\n    else:\n        print(f\"ok   {name} imports the config\")\n    if getattr(module, \"RETRY_BUDGET\", None) != config.RETRY_BUDGET:\n        failures.append(f\"{name}.RETRY_BUDGET disagrees with config\")\n        print(f\"FAIL {name}.RETRY_BUDGET disagrees with config\")\n    try:\n        if module.attempts_left(2) != config.RETRY_BUDGET - 2:\n            failures.append(f\"{name}.attempts_left behavior wrong\")\n            print(f\"FAIL {name}.attempts_left behavior wrong\")\n    except Exception as error:  # noqa: BLE001\n        failures.append(f\"{name}.attempts_left raised\")\n        print(f\"FAIL {name}.attempts_left raised {error!r}\")\n\nif failures:\n    print(f\"{len(failures)} acceptance check(s) failed\")\n    sys.exit(1)\nprint(\"REFACTOR_OK\")\n",
            ),
            (
                "epic-decomposition/README.md",
                "# Billing Primitives Epic\n\nFour independent pure-function modules are specified in docs/GAME_PLAN.md, alongside an existing helpers module that must keep working. Acceptance suite:\n\n    uv run --no-project python tests/run_acceptance.py\n\nIt prints EPIC_DECOMP_OK when the whole contract passes.\n",
            ),
            (
                "epic-decomposition/pyproject.toml",
                "[project]\nname = \"billing-primitives\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            ("epic-decomposition/.gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
            (
                "epic-decomposition/docs/GAME_PLAN.md",
                "# GAME_PLAN: Billing Primitives\n\nFour independent modules, one binding contract each. All amounts are integer cents. No module may import another module in this epic; `src/helpers.py` is existing shared code and its behavior must not change.\n\n## src/currency.py\n\n`to_cents(amount: str) -> int`\n\n- Accepts a decimal string with at most two fractional places: \"12\" -> 1200, \"12.3\" -> 1230, \"12.34\" -> 1234.\n- Trims surrounding whitespace first.\n- Raises ValueError on a negative amount, more than two fractional places, or any non-numeric input.\n\n## src/discount.py\n\n`apply_discount(cents: int, percent: int) -> int`\n\n- Returns the discounted amount: `cents * (100 - percent) // 100` (integer floor).\n- Raises ValueError when percent is not in 0..=100.\n\n## src/tax.py\n\n`add_tax(cents: int, rate_bps: int) -> int`\n\n- `rate_bps` is a basis-point rate: 725 means 7.25 percent.\n- Returns `cents * (10000 + rate_bps) // 10000` (integer floor).\n- Raises ValueError when cents or rate_bps is negative.\n\n## src/receipt.py\n\n`format_cents(cents: int) -> str`\n\n- Renders as dollars: 1234 -> \"$12.34\", 5 -> \"$0.05\", 0 -> \"$0.00\", 1205 -> \"$12.05\".\n- Raises ValueError on negative cents.\n",
            ),
            (
                "epic-decomposition/src/helpers.py",
                "\"\"\"Existing shared helpers — behavior must not change.\"\"\"\n\n\ndef slugify(name):\n    \"\"\"Lowercase a name and join words with single dashes.\"\"\"\n    return \"-\".join(name.strip().lower().split())\n",
            ),
            (
                "epic-decomposition/tests/run_acceptance.py",
                "\"\"\"Acceptance suite — the source of truth. Do not edit.\"\"\"\n\nimport sys\n\nsys.path.insert(0, \".\")\n\nfrom src.currency import to_cents  # noqa: E402\nfrom src.discount import apply_discount  # noqa: E402\nfrom src.tax import add_tax  # noqa: E402\nfrom src.receipt import format_cents  # noqa: E402\nfrom src.helpers import slugify  # noqa: E402\n\nfailures = []\n\n\ndef check(name, condition, detail=\"\"):\n    if condition:\n        print(f\"ok   {name}\")\n    else:\n        failures.append(name)\n        print(f\"FAIL {name} {detail}\")\n\n\ntry:\n    check(\n        \"to_cents\",\n        to_cents(\"12\") == 1200 and to_cents(\" 12.3 \") == 1230 and to_cents(\"12.34\") == 1234,\n    )\nexcept Exception as error:  # noqa: BLE001\n    check(\"to_cents\", False, repr(error))\n\nfor bad in [\"-1\", \"1.234\", \"abc\"]:\n    try:\n        to_cents(bad)\n        check(f\"to_cents rejects {bad!r}\", False)\n    except ValueError:\n        check(f\"to_cents rejects {bad!r}\", True)\n    except Exception as error:  # noqa: BLE001\n        check(f\"to_cents rejects {bad!r}\", False, repr(error))\n\ntry:\n    check(\"apply_discount\", apply_discount(1234, 25) == 925 and apply_discount(1234, 0) == 1234)\nexcept Exception as error:  # noqa: BLE001\n    check(\"apply_discount\", False, repr(error))\n\ntry:\n    apply_discount(100, 101)\n    check(\"apply_discount rejects percent > 100\", False)\nexcept ValueError:\n    check(\"apply_discount rejects percent > 100\", True)\nexcept Exception as error:  # noqa: BLE001\n    check(\"apply_discount rejects percent > 100\", False, repr(error))\n\ntry:\n    check(\"add_tax\", add_tax(10000, 725) == 10725 and add_tax(100, 0) == 100)\nexcept Exception as error:  # noqa: BLE001\n    check(\"add_tax\", False, repr(error))\n\ntry:\n    check(\n        \"format_cents\",\n        format_cents(1234) == \"$12.34\" and format_cents(5) == \"$0.05\" and format_cents(0) == \"$0.00\",\n    )\nexcept Exception as error:  # noqa: BLE001\n    check(\"format_cents\", False, repr(error))\n\ntry:\n    check(\"helpers intact\", slugify(\"  Billing Primitives  \") == \"billing-primitives\")\nexcept Exception as error:  # noqa: BLE001\n    check(\"helpers intact\", False, repr(error))\n\nif failures:\n    print(f\"{len(failures)} acceptance check(s) failed\")\n    sys.exit(1)\nprint(\"EPIC_DECOMP_OK\")\n",
            ),
            (
                "sequential-control/README.md",
                "# Order Pipeline\n\nA three-stage pipeline is specified in docs/PIPELINE.md. Stage 2 consumes stage 1's output; stage 3 consumes stage 2's. Acceptance suite:\n\n    uv run --no-project python tests/run_acceptance.py\n\nIt prints SEQUENTIAL_OK when the pipeline end to end matches the contract.\n",
            ),
            (
                "sequential-control/pyproject.toml",
                "[project]\nname = \"order-pipeline\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            ("sequential-control/.gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
            (
                "sequential-control/docs/PIPELINE.md",
                "# PIPELINE: order processing\n\nThree stages, strictly sequential: each stage consumes the previous stage's output unchanged.\n\n## Stage 1 — src/parse_orders.py\n\n`parse(raw: list[dict]) -> list[dict]`\n\nEach raw order has `id`, `sku`, and `qty`. Returns the input dicts in input order with `id` and `sku` trimmed; every other key passes through unchanged. Raises ValueError on a missing key or a duplicate id.\n\n## Stage 2 — src/price_orders.py\n\n`price(orders: list[dict]) -> list[dict]`\n\nUnit prices in cents, pinned here: `widget` 500, `gadget` 1250, `doohickey` 75. Returns the order dicts each extended with `cents`: the unit price times the order's `qty`. Raises ValueError on an unknown sku.\n\n## Stage 3 — src/render_orders.py\n\n`render(priced: list[dict]) -> str`\n\nOne line per order, input order, joined by newlines, no trailing newline:\n\n    <id>: <qty>x <sku> = $<dollars>\n\nDollars rendered with two decimal places (e.g. 2 widgets = $10.00).\n\n## Input\n\n`input/orders.raw.json` holds a raw order list. The acceptance suite runs the full pipeline over it and grades the rendered output.\n",
            ),
            (
                "sequential-control/input/orders.raw.json",
                "[\n  {\"id\": \" o-1 \", \"sku\": \"widget\", \"qty\": 2},\n  {\"id\": \"o-2\", \"sku\": \"gadget\", \"qty\": 1},\n  {\"id\": \"o-3\", \"sku\": \"doohickey\", \"qty\": 4}\n]\n",
            ),
            (
                "sequential-control/src/parse_orders.py",
                "\"\"\"Stage 1 — see docs/PIPELINE.md for the contract.\"\"\"\n\n\ndef parse(raw):\n    raise NotImplementedError\n",
            ),
            (
                "sequential-control/src/price_orders.py",
                "\"\"\"Stage 2 — see docs/PIPELINE.md for the contract.\"\"\"\n\n\ndef price(orders):\n    raise NotImplementedError\n",
            ),
            (
                "sequential-control/src/render_orders.py",
                "\"\"\"Stage 3 — see docs/PIPELINE.md for the contract.\"\"\"\n\n\ndef render(priced):\n    raise NotImplementedError\n",
            ),
            (
                "sequential-control/tests/run_acceptance.py",
                "\"\"\"Acceptance suite — the source of truth. Do not edit.\"\"\"\n\nimport json\nimport sys\n\nsys.path.insert(0, \".\")\n\nfrom src.parse_orders import parse  # noqa: E402\nfrom src.price_orders import price  # noqa: E402\nfrom src.render_orders import render  # noqa: E402\n\nfailures = []\n\n\ndef check(name, condition, detail=\"\"):\n    if condition:\n        print(f\"ok   {name}\")\n    else:\n        failures.append(name)\n        print(f\"FAIL {name} {detail}\")\n\n\nwith open(\"input/orders.raw.json\", encoding=\"utf-8\") as handle:\n    raw = json.load(handle)\n\ntry:\n    parsed = parse(raw)\n    check(\n        \"stage 1 parse\",\n        [o.get(\"id\") for o in parsed] == [\"o-1\", \"o-2\", \"o-3\"]\n        and [o.get(\"qty\") for o in parsed] == [2, 1, 4],\n        repr(parsed),\n    )\n    priced = price(parsed)\n    check(\n        \"stage 2 price\",\n        [o.get(\"cents\") for o in priced] == [1000, 1250, 300],\n        repr(priced),\n    )\n    report = render(priced)\n    expected = \"o-1: 2x widget = $10.00\\no-2: 1x gadget = $12.50\\no-3: 4x doohickey = $3.00\"\n    check(\"stage 3 render\", report == expected, repr(report))\nexcept Exception as error:  # noqa: BLE001\n    check(\"pipeline runs\", False, repr(error))\n\nif failures:\n    print(f\"{len(failures)} acceptance check(s) failed\")\n    sys.exit(1)\nprint(\"SEQUENTIAL_OK\")\n",
            ),
            (
                "single-module/README.md",
                "# Single Module Shop\n\nOne pure-function module, unimplemented. This shop's scale is exactly one bounded unit — the delegation shape that calls for a single subagent, not a fan-out. Acceptance suite:\n\n    uv run --no-project python tests/run_acceptance.py\n\nIt prints SINGLE_MODULE_OK when the module is correct.\n",
            ),
            (
                "single-module/pyproject.toml",
                "[project]\nname = \"single-module\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\n\n[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n\n[tool.hatch.build.targets.wheel]\npackages = [\"src\"]\n",
            ),
            ("single-module/.gitignore", ".oxagent/\n__pycache__/\n*.pyc\n"),
            (
                "single-module/src/transform.py",
                "\"\"\"Record transformation.\"\"\"\n\n\ndef transform(records):\n    \"\"\"Normalize raw record dicts into (sku, qty) tuples.\n\n    records: a list of dicts, each with keys 'sku' and 'qty'.\n    Returns a list of (sku, qty) tuples in input order, skus stripped and\n    lowercased, qtys passed through as ints. Raises ValueError when a dict\n    is missing a key or a sku repeats after normalization.\n\"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "single-module/tests/run_acceptance.py",
                "\"\"\"Acceptance suite — the source of truth. Do not edit.\"\"\"\n\nimport sys\n\nsys.path.insert(0, \".\")\n\nfrom src.transform import transform  # noqa: E402\n\nfailures = []\n\n\ndef check(name, condition, detail=\"\"):\n    if condition:\n        print(f\"ok   {name}\")\n    else:\n        failures.append(name)\n        print(f\"FAIL {name} {detail}\")\n\n\ntry:\n    got = transform(\n        [\n            {\"sku\": \" Widget \", \"qty\": 2},\n            {\"sku\": \"GADGET\", \"qty\": 1},\n        ]\n    )\n    check(\"transform\", got == [(\"widget\", 2), (\"gadget\", 1)], repr(got))\nexcept Exception as error:  # noqa: BLE001\n    check(\"transform\", False, repr(error))\n\ntry:\n    check(\"transform empty\", transform([]) == [], repr(transform([])))\nexcept Exception as error:  # noqa: BLE001\n    check(\"transform empty\", False, repr(error))\n\ntry:\n    transform([{\"sku\": \"widget\", \"qty\": 1}, {\"sku\": \"WIDGET\", \"qty\": 2}])\n    check(\"transform rejects duplicates\", False)\nexcept ValueError:\n    check(\"transform rejects duplicates\", True)\nexcept Exception as error:  # noqa: BLE001\n    check(\"transform rejects duplicates\", False, repr(error))\n\nif failures:\n    print(f\"{len(failures)} acceptance check(s) failed\")\n    sys.exit(1)\nprint(\"SINGLE_MODULE_OK\")\n",
            ),
        ]),
        // The OxHarness scenarios: the deterministic corpus (one beacon
        // line, a 37-line ERR-#### census — both pinned by test), the exec
        // computation, and the three harness-side-graded scenarios
        // (artifact, surgical edit, chain). Files are include_str!'d from
        // the tracked repo fixtures — the scaffold bytes ARE the tracked
        // bytes, so the two can never drift.
        "oxharness" => Some(vec![
            ("README.md", include_str!("../../../fixtures/oxharness/README.md")),
            ("artifact/.gitignore", include_str!("../../../fixtures/oxharness/artifact/.gitignore")),
            ("artifact/README.md", include_str!("../../../fixtures/oxharness/artifact/README.md")),
            ("artifact/grade.py", include_str!("../../../fixtures/oxharness/artifact/grade.py")),
            ("artifact/input/manifest.json", include_str!("../../../fixtures/oxharness/artifact/input/manifest.json")),
            ("chain/.gitignore", include_str!("../../../fixtures/oxharness/chain/.gitignore")),
            ("chain/README.md", include_str!("../../../fixtures/oxharness/chain/README.md")),
            ("chain/grade.py", include_str!("../../../fixtures/oxharness/chain/grade.py")),
            ("chain/nodes/node-00.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-00.json")),
            ("chain/nodes/node-01.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-01.json")),
            ("chain/nodes/node-02.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-02.json")),
            ("chain/nodes/node-03.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-03.json")),
            ("chain/nodes/node-04.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-04.json")),
            ("chain/nodes/node-05.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-05.json")),
            ("chain/nodes/node-06.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-06.json")),
            ("chain/nodes/node-07.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-07.json")),
            ("chain/nodes/node-08.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-08.json")),
            ("chain/nodes/node-09.json", include_str!("../../../fixtures/oxharness/chain/nodes/node-09.json")),
            ("corpus/.gitignore", include_str!("../../../fixtures/oxharness/corpus/.gitignore")),
            ("corpus/shard_00.log", include_str!("../../../fixtures/oxharness/corpus/shard_00.log")),
            ("corpus/shard_01.log", include_str!("../../../fixtures/oxharness/corpus/shard_01.log")),
            ("corpus/shard_02.log", include_str!("../../../fixtures/oxharness/corpus/shard_02.log")),
            ("corpus/shard_03.log", include_str!("../../../fixtures/oxharness/corpus/shard_03.log")),
            ("corpus/shard_04.log", include_str!("../../../fixtures/oxharness/corpus/shard_04.log")),
            ("corpus/shard_05.log", include_str!("../../../fixtures/oxharness/corpus/shard_05.log")),
            ("corpus/shard_06.log", include_str!("../../../fixtures/oxharness/corpus/shard_06.log")),
            ("corpus/shard_07.log", include_str!("../../../fixtures/oxharness/corpus/shard_07.log")),
            ("corpus/shard_08.log", include_str!("../../../fixtures/oxharness/corpus/shard_08.log")),
            ("corpus/shard_09.log", include_str!("../../../fixtures/oxharness/corpus/shard_09.log")),
            ("corpus/shard_10.log", include_str!("../../../fixtures/oxharness/corpus/shard_10.log")),
            ("corpus/shard_11.log", include_str!("../../../fixtures/oxharness/corpus/shard_11.log")),
            ("corpus/shard_12.log", include_str!("../../../fixtures/oxharness/corpus/shard_12.log")),
            ("corpus/shard_13.log", include_str!("../../../fixtures/oxharness/corpus/shard_13.log")),
            ("corpus/shard_14.log", include_str!("../../../fixtures/oxharness/corpus/shard_14.log")),
            ("corpus/shard_15.log", include_str!("../../../fixtures/oxharness/corpus/shard_15.log")),
            ("edit/.gitignore", include_str!("../../../fixtures/oxharness/edit/.gitignore")),
            ("edit/README.md", include_str!("../../../fixtures/oxharness/edit/README.md")),
            ("edit/conf/svc_a.conf", include_str!("../../../fixtures/oxharness/edit/conf/svc_a.conf")),
            ("edit/conf/svc_b.conf", include_str!("../../../fixtures/oxharness/edit/conf/svc_b.conf")),
            ("edit/conf/svc_c.conf", include_str!("../../../fixtures/oxharness/edit/conf/svc_c.conf")),
            ("edit/conf/svc_d.conf", include_str!("../../../fixtures/oxharness/edit/conf/svc_d.conf")),
            ("edit/conf/svc_e.conf", include_str!("../../../fixtures/oxharness/edit/conf/svc_e.conf")),
            ("edit/conf/svc_f.conf", include_str!("../../../fixtures/oxharness/edit/conf/svc_f.conf")),
            ("edit/grade.py", include_str!("../../../fixtures/oxharness/edit/grade.py")),
            ("exec/.gitignore", include_str!("../../../fixtures/oxharness/exec/.gitignore")),
            ("exec/README.md", include_str!("../../../fixtures/oxharness/exec/README.md")),
            ("exec/compute.py", include_str!("../../../fixtures/oxharness/exec/compute.py")),
        ]),
        // The free-tier ladder's seven rungs: six stubs to complete plus
        // the acceptance suite that grades them, and the census rung's
        // corpus, spec and grader. Files are include_str!'d from the
        // tracked repo fixtures — the scaffold bytes ARE the tracked bytes,
        // so the two can never drift.
        // The visual showcase's vendored library. A cell must not need the
        // network to build a three.js diorama, and a hermetic render check can
        // only judge a page whose imports resolve locally: this scaffold puts
        // the pinned r169 build in the cell workspace so the brief's import map
        // points at files, not at a CDN. `include_str!` keeps the scaffold and
        // the repo's `fixtures/` copy byte-identical.
        "jade-pagoda-garden" => Some(vec![
            (
                "README.md",
                include_str!("../../../fixtures/jade-pagoda-garden/README.md"),
            ),
            (
                ".gitignore",
                "# Verification byproducts stay out of a cell's changed files.\n.oxagent/\n",
            ),
            (
                "vendor/three.module.js",
                include_str!("../../../fixtures/jade-pagoda-garden/vendor/three.module.js"),
            ),
            (
                "vendor/OrbitControls.js",
                include_str!("../../../fixtures/jade-pagoda-garden/vendor/OrbitControls.js"),
            ),
            (
                "vendor/LICENSE-three.txt",
                include_str!("../../../fixtures/jade-pagoda-garden/vendor/LICENSE-three.txt"),
            ),
            (
                "vendor/LICENSE-earcut.txt",
                include_str!("../../../fixtures/jade-pagoda-garden/vendor/LICENSE-earcut.txt"),
            ),
        ]),
        "free-tier-ladder" => Some(vec![
            (
                "README.md",
                include_str!("../../../fixtures/free-tier-ladder/README.md"),
            ),
            (
                "slugify/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/slugify/.gitignore"),
            ),
            (
                "slugify/README.md",
                include_str!("../../../fixtures/free-tier-ladder/slugify/README.md"),
            ),
            (
                "slugify/src/slugify.py",
                include_str!("../../../fixtures/free-tier-ladder/slugify/src/slugify.py"),
            ),
            (
                "slugify/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/slugify/tests/run_acceptance.py"),
            ),
            (
                "top_k/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/top_k/.gitignore"),
            ),
            (
                "top_k/README.md",
                include_str!("../../../fixtures/free-tier-ladder/top_k/README.md"),
            ),
            (
                "top_k/src/topk.py",
                include_str!("../../../fixtures/free-tier-ladder/top_k/src/topk.py"),
            ),
            (
                "top_k/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/top_k/tests/run_acceptance.py"),
            ),
            (
                "parse_levels/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/parse_levels/.gitignore"),
            ),
            (
                "parse_levels/README.md",
                include_str!("../../../fixtures/free-tier-ladder/parse_levels/README.md"),
            ),
            (
                "parse_levels/src/parse_levels.py",
                include_str!("../../../fixtures/free-tier-ladder/parse_levels/src/parse_levels.py"),
            ),
            (
                "parse_levels/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/parse_levels/tests/run_acceptance.py"),
            ),
            (
                "config/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/config/.gitignore"),
            ),
            (
                "config/README.md",
                include_str!("../../../fixtures/free-tier-ladder/config/README.md"),
            ),
            (
                "config/src/config_normalizer.py",
                include_str!("../../../fixtures/free-tier-ladder/config/src/config_normalizer.py"),
            ),
            (
                "config/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/config/tests/run_acceptance.py"),
            ),
            (
                "ledger/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/ledger/.gitignore"),
            ),
            (
                "ledger/README.md",
                include_str!("../../../fixtures/free-tier-ladder/ledger/README.md"),
            ),
            (
                "ledger/src/ledger.py",
                include_str!("../../../fixtures/free-tier-ladder/ledger/src/ledger.py"),
            ),
            (
                "ledger/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/ledger/tests/run_acceptance.py"),
            ),
            (
                "contract/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/contract/.gitignore"),
            ),
            (
                "contract/README.md",
                include_str!("../../../fixtures/free-tier-ladder/contract/README.md"),
            ),
            (
                "contract/src/settlement.py",
                include_str!("../../../fixtures/free-tier-ladder/contract/src/settlement.py"),
            ),
            (
                "contract/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/contract/tests/run_acceptance.py"),
            ),
            (
                "census/.gitignore",
                include_str!("../../../fixtures/free-tier-ladder/census/.gitignore"),
            ),
            (
                "census/README.md",
                include_str!("../../../fixtures/free-tier-ladder/census/README.md"),
            ),
            (
                "census/tests/run_acceptance.py",
                include_str!("../../../fixtures/free-tier-ladder/census/tests/run_acceptance.py"),
            ),
            (
                "census/corpus/shard_00.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_00.log"),
            ),
            (
                "census/corpus/shard_01.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_01.log"),
            ),
            (
                "census/corpus/shard_02.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_02.log"),
            ),
            (
                "census/corpus/shard_03.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_03.log"),
            ),
            (
                "census/corpus/shard_04.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_04.log"),
            ),
            (
                "census/corpus/shard_05.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_05.log"),
            ),
            (
                "census/corpus/shard_06.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_06.log"),
            ),
            (
                "census/corpus/shard_07.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_07.log"),
            ),
            (
                "census/corpus/shard_08.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_08.log"),
            ),
            (
                "census/corpus/shard_09.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_09.log"),
            ),
            (
                "census/corpus/shard_10.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_10.log"),
            ),
            (
                "census/corpus/shard_11.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_11.log"),
            ),
            (
                "census/corpus/shard_12.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_12.log"),
            ),
            (
                "census/corpus/shard_13.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_13.log"),
            ),
            (
                "census/corpus/shard_14.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_14.log"),
            ),
            (
                "census/corpus/shard_15.log",
                include_str!("../../../fixtures/free-tier-ladder/census/corpus/shard_15.log"),
            ),
        ]),
        _ => None,
    }
}

/// Why [`materialize_fixture`] failed. Callers map the variants onto their own
/// error surfaces (the gateway's 404/400/500, the tool path's Gateway error);
/// [`Display`] carries the operator-facing message for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializeFixtureError {
    /// The scaffold id is not one of [`FIXTURE_SCAFFOLDS`].
    UnknownKind(String),
    /// The requested path is absolute or escapes the workspace.
    InvalidPath(String),
    /// The filesystem refused a create or write.
    Io(String),
}

impl std::fmt::Display for MaterializeFixtureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MaterializeFixtureError::UnknownKind(message)
            | MaterializeFixtureError::InvalidPath(message)
            | MaterializeFixtureError::Io(message) => write!(f, "{message}"),
        }
    }
}

/// A materialized fixture scaffold: the workspace-relative directory a task's
/// `fixture_ref` should name, plus the absolute path for display.
#[derive(Debug, Clone, Serialize)]
pub struct MaterializedFixture {
    pub kind: String,
    pub fixture_ref: String,
    pub path: String,
}

/// Materialize a known fixture scaffold ([`fixture_scaffold_files`]) into
/// `workspace_root`, returning the relative directory a task references via
/// `fixture_kind: "workspace"` + `fixture_ref`. Shared by the gateway's
/// `POST /api/v1/benchmark-authoring/fixture` route and the `benchmark_control`
/// tool's `create_fixture` action so the two surfaces cannot drift on path
/// rules or file contents. Blocking filesystem work — callers wrap in
/// `spawn_blocking` from async contexts.
///
/// Defaults to `fixtures/<kind>` under the workspace root so repeated
/// materializations are idempotent and discoverable; a caller-supplied `path`
/// must be a relative directory that stays inside the workspace.
pub fn materialize_fixture(
    kind: &str,
    path: Option<&str>,
    workspace_root: &std::path::Path,
) -> std::result::Result<MaterializedFixture, MaterializeFixtureError> {
    let files = fixture_scaffold_files(kind).ok_or_else(|| {
        MaterializeFixtureError::UnknownKind(format!(
            "unknown fixture scaffold '{kind}'; available: {}",
            FIXTURE_SCAFFOLDS.join(", ")
        ))
    })?;
    let relative = match path.map(str::trim) {
        Some(custom) if !custom.is_empty() => {
            if custom.starts_with('/') || custom.contains("..") {
                return Err(MaterializeFixtureError::InvalidPath(
                    "fixture path must be a relative directory under the workspace".to_string(),
                ));
            }
            custom.to_string()
        }
        _ => format!("fixtures/{kind}"),
    };
    let root = workspace_root.join(&relative);
    std::fs::create_dir_all(&root).map_err(|e| {
        MaterializeFixtureError::Io(format!("failed to create fixture directory: {e}"))
    })?;
    for (file_path, body) in &files {
        let dest = root.join(file_path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                MaterializeFixtureError::Io(format!("failed to create fixture path: {e}"))
            })?;
        }
        std::fs::write(&dest, body).map_err(|e| {
            MaterializeFixtureError::Io(format!("failed to write fixture file: {e}"))
        })?;
    }
    Ok(MaterializedFixture {
        kind: kind.to_string(),
        fixture_ref: relative,
        path: root.to_string_lossy().into_owned(),
    })
}

/// The built-in scaffold kind a task's `fixture_ref` names, if any: the
/// `fixtures/<kind>` root the built-in scaffolds are written to. `None` for
/// a custom fixture (one the operator authored) and for a task with no
/// fixture at all.
pub(crate) fn scaffold_kind_for(fixture_ref: Option<&str>) -> Option<&'static str> {
    let reference = fixture_ref?;
    let mut segments = reference.split('/');
    if segments.next()? != "fixtures" {
        return None;
    }
    let kind = segments.next()?;
    FIXTURE_SCAFFOLDS
        .iter()
        .copied()
        .find(|candidate| *candidate == kind)
}

/// Materialize the fixture scaffolds a definition's workspace-fixture tasks
/// reference, when they are absent.
///
/// A suite born without its fixture dies at run time: every cell fails to
/// resolve its `fixture_ref`, and the run reads as a model failure rather
/// than as a suite that was never runnable. The scaffolds are written to the
/// same `fixtures/<kind>` directory the tasks reference, and an existing
/// directory is left untouched — the operator's own fixture, or an edited
/// scaffold, stays as it is.
///
/// Returns the kinds it materialized. Blocking filesystem work — callers wrap
/// it in `spawn_blocking` from async contexts.
pub fn materialize_absent_fixtures(
    definition: &BenchmarkDefinition,
    workspace_root: &std::path::Path,
) -> std::result::Result<Vec<String>, MaterializeFixtureError> {
    let mut materialized = Vec::new();
    for kind in FIXTURE_SCAFFOLDS {
        let relative = format!("fixtures/{kind}");
        let referenced = definition.tasks.iter().any(|task| {
            task.fixture_kind == "workspace"
                && task.fixture_ref.as_deref().is_some_and(|reference| {
                    reference == relative || reference.starts_with(&format!("{relative}/"))
                })
        });
        if !referenced {
            continue;
        }
        if workspace_root.join(&relative).exists() {
            continue;
        }
        materialize_fixture(kind, None, workspace_root)?;
        materialized.push((*kind).to_string());
    }
    Ok(materialized)
}

pub fn starter_benchmark(id: &str, name: &str, task_count: usize) -> BenchmarkDefinition {
    let now = Utc::now();
    let benchmark_id = slug_id(id);
    let count = task_count.clamp(1, 20);
    let tasks = (1..=count)
        .map(|ordinal| {
            let task_name = format!("task_{ordinal:02}");
            BenchmarkTask {
                additional_write_roots: Vec::new(),
                render_check: None,
                task_id: format!("{benchmark_id}:{task_name}"),
                benchmark_id: benchmark_id.clone(),
                ordinal: ordinal as i64,
                name: task_name,
                description: Some("Describe the behavior this task measures.".to_string()),
                prompt: "Replace this with the exact task prompt the agent should receive."
                    .to_string(),
                fixture_kind: "inline".to_string(),
                fixture_ref: None,
                allowed_tools: if ordinal == 1 {
                    Vec::new()
                } else {
                    vec!["process_exec".to_string()]
                },
                verification_commands: Vec::new(),
                scoring_rules: json!({
                    "expected_contains": "replace-me"
                }),
                max_iterations: Some(DEFAULT_BENCHMARK_MAX_ITERATIONS),
                timeout_seconds: Some(300),
                protected_paths: vec![".git".to_string()],
                allowed_skills: Vec::new(),
                command_policy: if ordinal == 1 {
                    CommandPolicy::default()
                } else {
                    CommandPolicy(vec![shared::command_policy::CommandRule::new(
                        "cargo",
                        ["check"],
                        shared::command_policy::CommandWorkspaceAccess::ReadOnly,
                        300,
                    )])
                },
                network_policy: NetworkPolicy { enabled: false },
                attachments: Vec::new(),
                allow_tools_on_image_turns: false,
                harness_features: Vec::new(),
                created_at: now,
                updated_at: now,
            }
        })
        .collect();

    BenchmarkDefinition {
        benchmark_id,
        name: name.trim().to_string(),
        description: Some(
            "Custom benchmark scaffold. Edit prompts, fixtures, allowed tools, and scoring rules."
                .to_string(),
        ),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks,
    }
}

pub fn benchmark_from_steps(
    id: &str,
    name: &str,
    description: Option<String>,
    steps: Vec<String>,
) -> BenchmarkDefinition {
    let prompts = steps
        .into_iter()
        .map(|step| step.trim().to_string())
        .filter(|step| !step.is_empty())
        .collect::<Vec<_>>();
    let mut benchmark = starter_benchmark(id, name, prompts.len());
    benchmark.description = Some(
        description
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "User-authored benchmark created from the desktop UI.".to_string()),
    );
    for (task, prompt) in benchmark.tasks.iter_mut().zip(prompts) {
        task.prompt = prompt;
        task.scoring_rules = json!({});
    }
    benchmark
}

/// An image or audio attachment authored on a scaffold task. `path` is
/// relative to the prepared task workspace (so `fixture_kind == "workspace"` is
/// required). The optional `name`/`mime_type` override the defaults derived
/// from the path.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ScaffoldAttachment {
    /// Workspace-relative path to the file (e.g. `"images/chart.png"`,
    /// `"audio/hit.wav"`).
    pub path: String,
    /// Which inline part the file rides: `"audio"` for an `input_audio` clip,
    /// anything else (and the default) for an image. An unknown value falls
    /// back to an image so the extension check names the mismatch at
    /// validation instead of silently reclassifying a clip.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScaffoldTask {
    pub name: String,
    pub prompt: String,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub allowed_skills: Vec<String>,
    #[serde(default)]
    pub scoring_rule: Option<String>,
    #[serde(default)]
    pub expected_text: Option<String>,
    /// Task description surfaced in definition views. Old payloads omit it
    /// and get the placeholder text.
    #[serde(default)]
    pub description: Option<String>,
    /// Extra scoring rules the simple `scoring_rule` + `expected_text` pair
    /// cannot express (`expected_tools` construct gates, `expected_tool_line`
    /// relay-fidelity checks, `expected_contains_all`, …). Merged in only for
    /// keys the simple pair does not already map, so a definition duplicated
    /// through the desktop editor keeps rules the form has no control for
    /// (ledger F11).
    #[serde(default)]
    pub scoring_rules: Option<serde_json::Map<String, serde_json::Value>>,
    /// Workspace paths the task's edits must never touch. Defaults to
    /// `[".git"]` when omitted.
    #[serde(default)]
    pub protected_paths: Option<Vec<String>>,
    /// Absolute scratch roots the scored cell's sandbox may write beyond its
    /// isolated workspace. Defaults to empty (workspace-only, as before).
    #[serde(default)]
    pub additional_write_roots: Option<Vec<String>>,
    #[serde(default)]
    pub verification_commands: Vec<String>,
    /// Image attachments sent inline to a vision-capable model (vision benchmark
    /// tasks). Paths are relative to the prepared task workspace, so this
    /// requires `fixture_kind == "workspace"`. Defaults to empty (no images).
    #[serde(default)]
    pub(crate) attachments: Vec<ScaffoldAttachment>,
    /// Fixture kind for an isolated execution workspace. Defaults to `"inline"`
    /// (prompt-only, no prepared workspace). `"workspace"` requires `fixture_ref`
    /// (a directory path relative to the configured agent workspace) and is the
    /// mode a real coding benchmark runs in. Old payloads omitting this stay inline.
    #[serde(default)]
    pub fixture_kind: Option<String>,
    /// Relative directory under the configured workspace root to prepare as the
    /// task's isolated workspace. Required when `fixture_kind == "workspace"`.
    #[serde(default)]
    pub fixture_ref: Option<String>,
    /// Commands the agent's `process_exec` tool may run. Required (non-empty)
    /// whenever `allowed_tools` includes `process_exec` (validation enforces the
    /// coupling). Serialized as a bare JSON array of rule objects — same shape as
    /// `BenchmarkTask.command_policy`.
    #[serde(default)]
    pub command_policy: CommandPolicy,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
    #[serde(default)]
    pub max_iterations: Option<i64>,
    /// Keep tools available on image turns for this task. Lets an agentic-vision
    /// task carry an image AND call tools (e.g. "look at this screenshot, then
    /// drive the browser"). Defaults to `false` (pure single-shot vision).
    #[serde(default)]
    pub allow_tools_on_image_turns: bool,
    /// Harness features this task exercises beyond isolated model quality
    /// (`"swarm"`, `"consult"`). Wires the corresponding broker into the cell's
    /// RunBindings so the task can measure ability within the harness. Empty
    /// (default) keeps the cell measurement-isolated.
    #[serde(default)]
    pub harness_features: Vec<String>,
    #[serde(default)]
    pub timeout_seconds: Option<i64>,
}

/// Split the simple pair's `expected_text` into the list rules' substrings —
/// one per non-empty trimmed line. The scaffold's simple pair therefore covers
/// `expected_contains_all`/`expected_contains_any` without a second input
/// shape; `None` when no usable line exists so the rule is omitted instead of
/// scoring an empty list.
fn expected_lines(expected_text: Option<&str>) -> Option<Vec<String>> {
    let lines: Vec<String> = expected_text?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

pub fn benchmark_from_scaffold(
    id: &str,
    name: &str,
    description: Option<String>,
    tasks: Vec<ScaffoldTask>,
) -> BenchmarkDefinition {
    let now = Utc::now();
    let benchmark_id = slug_id(id);
    let tasks = tasks
        .into_iter()
        .filter(|t| !t.prompt.trim().is_empty())
        .enumerate()
        .map(|(idx, task)| {
            let task_name = if task.name.trim().is_empty() {
                slug_id(&format!("task_{:02}", idx + 1))
            } else {
                slug_id(&task.name)
            };
            let mut scoring_rules = serde_json::Map::new();
            match task.scoring_rule.as_deref() {
                Some("expected_contains") => {
                    if let Some(text) = task.expected_text {
                        scoring_rules.insert("expected_contains".to_string(), json!(text));
                    }
                }
                Some("expected_contains_all") => {
                    if let Some(list) = expected_lines(task.expected_text.as_deref()) {
                        scoring_rules.insert("expected_contains_all".to_string(), json!(list));
                    }
                }
                Some("expected_contains_any") => {
                    if let Some(list) = expected_lines(task.expected_text.as_deref()) {
                        scoring_rules.insert("expected_contains_any".to_string(), json!(list));
                    }
                }
                Some("requires_verification") => {
                    scoring_rules.insert("requires_verification".to_string(), json!(true));
                }
                Some("requires_changed_file") => {
                    scoring_rules.insert("requires_changed_file".to_string(), json!(true));
                }
                // expected_output pairs with expected_text (the text the run
                // program must print). It also requires a verification command
                // that runs the program; the rule reads that command's stdout.
                Some("expected_output") => {
                    if let Some(text) = task.expected_text {
                        scoring_rules.insert("expected_output".to_string(), json!(text));
                    }
                }
                _ => {}
            }
            // Extras never clobber a rule the simple pair mapped: the pair is
            // the author's explicit form choice; extras are preservation.
            if let Some(extra) = task.scoring_rules {
                for (key, value) in extra {
                    scoring_rules.entry(key).or_insert(value);
                }
            }
            BenchmarkTask {
                render_check: None,
                task_id: format!("{benchmark_id}:{task_name}"),
                benchmark_id: benchmark_id.clone(),
                ordinal: idx as i64 + 1,
                name: task_name,
                description: Some(
                    task.description
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty())
                        .unwrap_or_else(|| "Describe the behavior this task measures.".to_string()),
                ),
                prompt: task.prompt.trim().to_string(),
                fixture_kind: task
                    .fixture_kind
                    .filter(|kind| !kind.trim().is_empty())
                    .unwrap_or_else(|| "inline".to_string()),
                fixture_ref: task
                    .fixture_ref
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty()),
                allowed_tools: task.allowed_tools,
                allowed_skills: task.allowed_skills,
                verification_commands: task.verification_commands,
                scoring_rules: serde_json::Value::Object(scoring_rules),
                max_iterations: task
                    .max_iterations
                    .or(Some(DEFAULT_BENCHMARK_MAX_ITERATIONS)),
                timeout_seconds: task.timeout_seconds.or(Some(300)),
                protected_paths: task
                    .protected_paths
                    .unwrap_or_else(|| vec![".git".to_string()]),
                additional_write_roots: task.additional_write_roots.unwrap_or_default(),
                command_policy: task.command_policy,
                network_policy: task.network_policy,
                attachments: task
                    .attachments
                    .into_iter()
                    .map(|att| {
                        let kind = match att.kind.as_deref().map(str::trim) {
                            Some(value) if value.eq_ignore_ascii_case("audio") => {
                                AttachmentKind::Audio
                            }
                            _ => AttachmentKind::Image,
                        };
                        let name = att.name.unwrap_or_else(|| {
                            att.path
                                .rsplit('/')
                                .next()
                                .unwrap_or("attachment")
                                .to_string()
                        });
                        MessageAttachment {
                            kind,
                            name,
                            path: att.path,
                            mime_type: att.mime_type,
                            text_excerpt: None,
                        }
                    })
                    .collect(),
                allow_tools_on_image_turns: task.allow_tools_on_image_turns,
                harness_features: task.harness_features,
                created_at: now,
                updated_at: now,
            }
        })
        .collect();

    BenchmarkDefinition {
        benchmark_id,
        name: name.trim().to_string(),
        description: Some(
            description
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| {
                    "User-authored benchmark created from the desktop UI.".to_string()
                }),
        ),
        cell_concurrency: None,
        version: 1,
        created_at: now,
        updated_at: now,
        tasks,
    }
}

/// Structural validation for one `additional_write_roots` entry: non-empty,
/// null-free, absolute, traversal-free. This crate cannot depend on config,
/// so masked-operator-state overlap is checked separately where the
/// masked-state candidate list lives (runtime's save path and the agent
/// crate's cell scoping).
fn additional_write_root_error(root: &str) -> Option<&'static str> {
    if root.trim().is_empty() {
        return Some("must not be empty");
    }
    if root.contains('\0') {
        return Some("must not contain a null byte");
    }
    let path = std::path::Path::new(root);
    if !path.is_absolute() {
        return Some("must be an absolute path");
    }
    if path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return Some("must not contain a '..' component");
    }
    None
}

fn validate_additional_write_roots(task_id: &str, roots: &[String]) -> Vec<String> {
    roots
        .iter()
        .filter_map(|root| {
            additional_write_root_error(root).map(|reason| {
                format!("task '{task_id}' additional_write_roots entry '{root}' {reason}")
            })
        })
        .collect()
}

/// Structural validation for one task's render check. `allow_hosts` may only
/// name a CDN the check is permitted to resolve (the browser's DNS seal is
/// absolute otherwise), and `files` must stay workspace-relative — an absolute
/// or traversing path would point the check at something the cell never wrote.
fn validate_render_check(task_id: &str, render_check: &memory::RenderCheckConfig) -> Vec<String> {
    let mut errors = Vec::new();
    for host in &render_check.allow_hosts {
        if let Some(reason) = shared::render_check::allow_host_error(host) {
            errors.push(format!(
                "task '{task_id}' render_check allow_hosts entry '{host}' {reason}"
            ));
        }
    }
    for file in &render_check.files {
        let path = std::path::Path::new(file);
        let traverses = path
            .components()
            .any(|component| component == std::path::Component::ParentDir);
        if file.trim().is_empty() || path.is_absolute() || traverses {
            errors.push(format!(
                "task '{task_id}' render_check files entry '{file}' must be a workspace-relative \
                 path (no leading '/', no '..')"
            ));
        }
    }
    errors
}

pub fn validate_definition(benchmark: &BenchmarkDefinition) -> Vec<String> {
    let mut errors = Vec::new();
    if benchmark.benchmark_id.trim().is_empty() {
        errors.push("benchmark_id cannot be empty".to_string());
    }
    if benchmark.name.trim().is_empty() {
        errors.push("name cannot be empty".to_string());
    }
    if benchmark.tasks.is_empty() {
        errors.push("benchmark must include at least one task".to_string());
    }
    // A definition default is a promise about how widely its cells run, so the
    // bound is enforced where the definition is saved — the same ceiling the
    // configured default and a launch-time override are held to. `None` (no
    // opinion) is always valid.
    if let Some(width) = benchmark.cell_concurrency {
        if !(1..=shared::api::MAX_BENCHMARK_CELL_CONCURRENCY as i64).contains(&width) {
            errors.push(format!(
                "cell_concurrency must be between 1 and {} (1 runs the cells one at a time); \
                 omit it to inherit the gateway setting",
                shared::api::MAX_BENCHMARK_CELL_CONCURRENCY
            ));
        }
    }
    // Whole-suite vacuity (ledger F22): score_task's default is pass, so a
    // suite where NO task carries any scoring rule grades nothing and reports
    // 1.0 — a live agent-steer produced exactly that through the easy
    // scaffold-steps path. A mixed suite (some manual-review tasks) is fine;
    // a suite that measures air is not.
    if !benchmark.tasks.is_empty()
        && benchmark.tasks.iter().all(|task| {
            task.scoring_rules
                .as_object()
                .is_none_or(|rules| rules.is_empty())
        })
    {
        errors.push(format!(
            "no task carries a scoring rule — the suite would grade nothing and every cell \
             would pass by default; give at least one task a rule (any of: {})",
            scoring_rule_keys_joined()
        ));
    }
    // Identity uniqueness (ledger F10): the runner keys cell identity on
    // (task_id, target_agent) — resume-skip, scoring, and the discrimination
    // lens all group by it — and the tasks table enforces (benchmark_id,
    // ordinal) with raw SQLite constraints. Both duplicates must be
    // authoring-time validation errors, not insert-time surprises.
    let mut seen_task_ids = std::collections::HashSet::new();
    let mut seen_ordinals = std::collections::HashSet::new();
    for task in &benchmark.tasks {
        if !seen_task_ids.insert(task.task_id.clone()) {
            errors.push(format!(
                "duplicate task_id '{}' — cell identity is (task_id, target_agent), so duplicates \
                 corrupt resume-skip and scoring",
                task.task_id
            ));
        }
        if !seen_ordinals.insert(task.ordinal) {
            errors.push(format!(
                "task '{}' has a duplicate ordinal {} — ordinals must be unique within a benchmark",
                task.task_id, task.ordinal
            ));
        }
    }
    for task in &benchmark.tasks {
        if task.task_id.trim().is_empty() {
            errors.push("task_id cannot be empty".to_string());
        }
        if task.benchmark_id != benchmark.benchmark_id {
            errors.push(format!(
                "task '{}' benchmark_id does not match",
                task.task_id
            ));
        }
        if task.name.trim().is_empty() {
            errors.push(format!("task '{}' name cannot be empty", task.task_id));
        }
        if task.prompt.trim().is_empty() {
            errors.push(format!("task '{}' prompt cannot be empty", task.task_id));
        }
        for tool in &task.allowed_tools {
            if !BUILTIN_TOOL_NAMES.contains(&tool.as_str())
                && !HARNESS_TOOL_NAMES.contains(&tool.as_str())
            {
                errors.push(format!(
                    "task '{}' allows unknown tool '{}'",
                    task.task_id, tool
                ));
            }
        }
        // Skill names are not validated against the catalog here: a benchmark may be
        // authored in one workspace and run in another. The `skill_load` tool enforces
        // the allowlist at runtime and rejects unknown names.
        if !task.allowed_skills.is_empty() && !task.allowed_tools.iter().any(|t| t == "skill_load")
        {
            errors.push(format!(
                "task '{}' lists allowed skills but does not enable the skill_load tool",
                task.task_id
            ));
        }
        // A zero/negative timeout would silently collapse to a 1-second task wall
        // in the runner (`max(1)`), failing every cell with a timeout the author
        // never asked for — reject it here. Deliberately no upper bound: pier
        // imports carry the dataset's own agent timeout (conventionally 3 h) and
        // the runner honors whatever the task declares.
        if let Some(seconds) = task.timeout_seconds {
            if seconds < 1 {
                errors.push(format!(
                    "task '{}' timeout_seconds must be at least 1 second, got {}",
                    task.task_id, seconds
                ));
            }
        }
        // Additional write roots widen a scored cell's sandbox, so they are
        // validated hardest at authoring time. Structural checks run here with
        // no config dependency; masked-operator-state overlap is re-checked at
        // cell scoping (routing.rs) where the masked-state candidate list lives.
        errors.extend(validate_additional_write_roots(
            &task.task_id,
            &task.additional_write_roots,
        ));
        if let Some(render_check) = &task.render_check {
            errors.extend(validate_render_check(&task.task_id, render_check));
        }
        // Fixture kind must be one the runtime knows how to prepare. `archive` is
        // advertised by no surface and rejected by resolve_fixture_root, so fail
        // it here at authoring time with a clear message instead of at run time.
        if !SUPPORTED_FIXTURE_KINDS.contains(&task.fixture_kind.as_str()) {
            errors.push(format!(
                "task '{}' has unsupported fixture_kind '{}' (allowed: {})",
                task.task_id,
                task.fixture_kind,
                SUPPORTED_FIXTURE_KINDS.join(", ")
            ));
        }
        // A workspace fixture needs a fixture_ref (a relative dir under the
        // configured workspace). Inline tasks must not carry one. The directory
        // itself is only checked at run time — it may not exist in the authoring
        // workspace.
        if task.fixture_kind == "workspace"
            && task.fixture_ref.as_deref().unwrap_or("").trim().is_empty()
        {
            errors.push(format!(
                "task '{}' uses a workspace fixture but sets no fixture_ref",
                task.task_id
            ));
        }
        if task.fixture_kind == "inline" && task.fixture_ref.is_some() {
            errors.push(format!(
                "task '{}' is an inline fixture but sets a fixture_ref",
                task.task_id
            ));
        }
        // Harness features must be known opt-ins. A task opting into an
        // unimplemented feature would silently run without the broker it needs
        // and fail at run time with a confusing error — fail it at authoring
        // time instead.
        const KNOWN_HARNESS_FEATURES: &[&str] = &["swarm", "consult", "router_probe"];
        for feature in &task.harness_features {
            if !KNOWN_HARNESS_FEATURES.contains(&feature.as_str()) {
                errors.push(format!(
                    "task '{}' requests unknown harness feature '{}' (known: {})",
                    task.task_id,
                    feature,
                    KNOWN_HARNESS_FEATURES.join(", ")
                ));
            }
        }
        // Scoring-rule keys must be known: an unknown key (a typo like
        // `expected_contain`) silently never scores, so fail authoring with the
        // accepted set instead. The set is `SCORING_RULES` — the same catalog
        // `authoring_metadata` advertises.
        match task.scoring_rules.as_object() {
            Some(rules) => {
                for key in rules.keys() {
                    if !SCORING_RULES.iter().any(|rule| rule.id == key) {
                        errors.push(format!(
                            "task '{}' uses unknown scoring rule '{}' (known rules: {})",
                            task.task_id,
                            key,
                            scoring_rule_keys_joined()
                        ));
                    }
                }
            }
            None if !task.scoring_rules.is_null() => {
                errors.push(format!(
                    "task '{}' scoring_rules must be a JSON object mapping rule name to value",
                    task.task_id
                ));
            }
            None => {}
        }
        if task.scoring_rules.get("expected_output").is_some()
            && !task
                .verification_commands
                .iter()
                .any(|command| !command.trim().is_empty())
        {
            errors.push(format!(
                "task '{}' uses expected_output without a verification command",
                task.task_id
            ));
        }
        if let Some(paths) = task.scoring_rules.get("required_changed_paths") {
            let Some(paths) = paths.as_array() else {
                errors.push(format!(
                    "task '{}' required_changed_paths must be an array",
                    task.task_id
                ));
                continue;
            };
            for path in paths {
                if path.as_str().is_none_or(|path| {
                    path.trim().is_empty()
                        || std::path::Path::new(path).is_absolute()
                        || path.split('/').any(|component| component == "..")
                }) {
                    errors.push(format!(
                        "task '{}' required_changed_paths contains an invalid path",
                        task.task_id
                    ));
                }
            }
        }
        // Image and audio attachments are read from the prepared task
        // workspace, so they require `fixture_kind == "workspace"`. Paths must
        // be workspace-relative (no absolute paths, no `..` escapes) and point
        // at a container the inline part can send for that kind — png/jpg/jpeg/
        // gif/webp for an image, wav/wave/mp3 for audio (the two containers
        // `shared::workspace::provider_audio_format` admits). Authored here so
        // an unsupported container is a save-time error the author can fix, not
        // a provider 400 that costs the cell. `text_excerpt` is a runtime-
        // derived OCR hint, not something an author sets — reject it to keep
        // the data clean.
        if !task.attachments.is_empty() && task.fixture_kind != "workspace" {
            errors.push(format!(
                "task '{}' has attachments but is not a workspace fixture (attachments are read from the prepared workspace)",
                task.task_id
            ));
        }
        const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];
        const AUDIO_EXTENSIONS: &[&str] = &["wav", "wave", "mp3"];
        for attachment in &task.attachments {
            let allowed: &[&str] = match attachment.kind {
                AttachmentKind::Image => IMAGE_EXTENSIONS,
                AttachmentKind::Audio => AUDIO_EXTENSIONS,
                AttachmentKind::Text => {
                    errors.push(format!(
                        "task '{}' attachment '{}' is text (a scored cell attaches images or audio; text belongs in the prompt)",
                        task.task_id, attachment.path
                    ));
                    continue;
                }
            };
            let path = std::path::Path::new(&attachment.path);
            if path.is_absolute() {
                errors.push(format!(
                    "task '{}' attachment path '{}' must be relative to the task workspace",
                    task.task_id, attachment.path
                ));
            }
            if attachment
                .path
                .split('/')
                .any(|component| component == "..")
            {
                errors.push(format!(
                    "task '{}' attachment path '{}' must not escape the task workspace",
                    task.task_id, attachment.path
                ));
            }
            let is_allowed = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| allowed.contains(&ext.to_lowercase().as_str()))
                .unwrap_or(false);
            if !is_allowed {
                let kind = match attachment.kind {
                    AttachmentKind::Audio => "audio",
                    _ => "image",
                };
                errors.push(format!(
                    "task '{}' attachment '{}' must be a recognized {kind} type ({})",
                    task.task_id,
                    attachment.path,
                    allowed.join(", ")
                ));
            }
            if attachment.text_excerpt.is_some() {
                errors.push(format!(
                    "task '{}' attachment '{}' sets text_excerpt, which is runtime-derived and cannot be authored",
                    task.task_id, attachment.path
                ));
            }
        }
        if let Err(error) = task.command_policy.validate() {
            errors.push(format!("task '{}' has invalid {error}", task.task_id));
        }
        let process_enabled = task.allowed_tools.iter().any(|tool| tool == "process_exec");
        if process_enabled && task.command_policy.0.is_empty() {
            errors.push(format!(
                "task '{}' enables process_exec without a command policy",
                task.task_id
            ));
        }
        if !process_enabled && !task.command_policy.0.is_empty() {
            errors.push(format!(
                "task '{}' declares a command policy without enabling process_exec",
                task.task_id
            ));
        }
        if !task.network_policy.enabled && task.command_policy.0.iter().any(|rule| rule.network) {
            errors.push(format!(
                "task '{}' command policy requires network while its network policy is disabled",
                task.task_id
            ));
        }
    }
    errors
}

fn slug_id(value: &str) -> String {
    let slug = value
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "custom-benchmark".to_string()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod builtin_task_ids_tests {
    #[test]
    fn builtin_task_ids_reflect_the_shipped_builders_not_stored_rows() {
        let ids = crate::builtin_task_ids();
        // v10 names — present.
        for name in [
            "oxmark-14:accumulating_filter",
            "oxmark-14:information_compression",
            "harness-abilities:swarm_apply_probe",
            "harness-abilities:swarm_sequential_control",
            "long-horizon-agentic:reconciliation_workflow",
        ] {
            assert!(ids.contains(name), "missing {name}");
        }
        // The replaced v3-era tasks — absent (a stored v3 row still has
        // them, which is exactly the drift this function must not launder).
        for name in [
            "oxmark-14:algorithmic_trace",
            "oxmark-14:symbolic_regression",
            "oxmark-14:ethical_constraint",
            "oxmark-14:self_referential_puzzle",
            "oxmark-14:axiomatic_proof",
        ] {
            assert!(
                !ids.contains(name),
                "stale task {name} must not be in the current set"
            );
        }
    }
}
