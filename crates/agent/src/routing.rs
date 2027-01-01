//! Adaptive agent routing: classifying a message, scoring candidate models,
//! building the route-context record, and computing the scoped benchmark
//! config. These are pure transforms over `config`/`shared` types; the
//! `AgentPool` methods in [`crate::fleet`] call into them during dispatch.

use crate::{AgentRouteContext, AUTO_AGENT_ID};
use llm_providers::{ApiMode, ProviderType};
use shared::error::Error;
use shared::types::SessionId;
use std::collections::HashSet;

/// Coarse task category derived from the message shape, used to prefer a local
/// model for quick chat and a stronger model for planning/coding/vision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteTask {
    QuickChat,
    Planning,
    LongContext,
    Vision,
}

impl RouteTask {
    pub(super) fn classify(message: &str, has_images: bool) -> Self {
        if has_images {
            return Self::Vision;
        }
        let lower = message.to_lowercase();
        if message.len() > 8_000 || lower.contains("long context") || lower.contains("entire repo")
        {
            return Self::LongContext;
        }
        // Question-shape guard: an explicit '?' marks an information-seeking
        // send, and Planning keywords inside a question are usually mentions,
        // not commands ("how does the new test prove it?"). Classifying those
        // as workspace actions makes the tool-required enforcement discard a
        // Perfectly good prose answer as an llm_error (E2E a
        // "what did you change / how does the test prove it" recap ask died
        // exactly that way). Only an unambiguous action verb keeps a question
        // on the workspace-action path — erring toward the informational read
        // costs nothing: the completion gate and verification nudge still
        // hold genuinely lazy work, and tool_choice stays Auto for asks that
        // never needed a tool.
        const ACTION_VERBS: &[&str] = &["fix", "implement", "refactor", "scaffold"];
        if lower.contains('?') && !contains_any(&lower, ACTION_VERBS) {
            return Self::QuickChat;
        }
        if contains_any(
            &lower,
            &[
                "fix",
                "debug",
                "error",
                "stack trace",
                "test",
                "cargo",
                "clippy",
                "diff",
                "implement",
                "refactor",
                "compile",
                "workspace",
                "pull request",
            ],
        ) {
            return Self::Planning;
        }
        if contains_any(
            &lower,
            &[
                "plan",
                "strategy",
                "architecture",
                "design",
                "review",
                "tradeoff",
                "roadmap",
            ],
        ) {
            return Self::Planning;
        }
        Self::QuickChat
    }

    /// Planning and long-context requests are the task classes where a
    /// project turn must gather or mutate workspace state before it can claim
    /// completion. Quick chat and direct vision answers remain tool-optional.
    pub(super) fn requires_workspace_action(self) -> bool {
        matches!(self, Self::Planning | Self::LongContext)
    }
}

/// The balanced-posture tool-required predicate: hold a prose-only final
/// only when the reply reads as confident work shape — an action verb in
/// play AND no `?` anywhere (a question is an ask, not a refusal to work).
/// Handholding keeps the plain policy classification; trusted honors
/// prose-only answers outright.
pub(crate) fn confident_work_shape_reply(prose: &str) -> bool {
    const CONFIDENT_WORK_VERBS: &[&str] = &[
        "fix",
        "implement",
        "refactor",
        "scaffold",
        "debug",
        "build",
        "write",
        "edit",
        "update",
        "add",
        "create",
        "migrate",
        "delete",
        "remove",
        "run",
        "test",
        "commit",
        "push",
        "revert",
        "rewrite",
        "extend",
        "wire",
        "start",
        "continue",
    ];
    if prose.contains('?') || prose.contains('？') {
        return false;
    }
    contains_any(&prose.to_ascii_lowercase(), CONFIDENT_WORK_VERBS)
}

pub(super) fn contains_any(value: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| value.contains(needle))
}

pub(super) fn fallback_eligible(error: &Error) -> bool {
    match error {
        Error::Timeout(_) => true,
        Error::Llm(message) => {
            let lower = message.to_lowercase();
            lower.contains("429")
                || lower.contains("500")
                || lower.contains("502")
                || lower.contains("503")
                || lower.contains("504")
                || lower.contains("rate limit")
                || lower.contains("rate_limit")
                || lower.contains("timed out")
                || lower.contains("connection")
                || lower.contains("temporar")
                // The runner's empty-response exhaustion ("Provider returned
                // an empty response after N retries") is a provider-side
                // failure, not a verdict on the request — another Big in the
                // fleet can answer it (a goal continuation can die
                // on one opencode profile's empty streak while other Bigs
                // stay healthy).
                || lower.contains("empty response")
                // A profile that cannot carry this run's shape is one bad
                // pick, not a dead run: a multimodal request routed at a
                // text-only endpoint 404s with "No endpoints found that
                // support image input", and an auth failure is that
                // profile's key, not the task. Both must fail over.
                || lower.contains("support image input")
                || lower.contains("401")
                || (cfg!(test) && lower.contains("no scripted response left"))
        }
        Error::Auth(_) | Error::Serialization(_) | Error::Config(_) | Error::Tool(_) => false,
        _ => false,
    }
}

pub(super) fn route_context(
    session_id: &SessionId,
    requested: Option<&str>,
    selected: &str,
) -> AgentRouteContext {
    let requested_agent = requested
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);
    let route_mode = if requested_agent
        .as_deref()
        .is_some_and(|value| value != AUTO_AGENT_ID)
    {
        "manual"
    } else {
        "auto"
    };
    AgentRouteContext {
        thread_id: session_id.clone(),
        route_mode: route_mode.to_string(),
        requested_agent,
        selected_agent: selected.to_string(),
    }
}

/// The scoping every harness-issued child shares — a scored benchmark cell, a
/// swarm child, a consult child: the tool surface is exactly `allowed_tools`,
/// under the run's command/network policy with no operator prefix grants
/// riding along, and the task's declared turn budget outranks the provider's.
/// The one derivation of that surface; each launch kind layers only its own
/// delta on top (a cell's hermeticity set, a child's approval policy and
/// sandbox override).
fn scoped_harness_config(
    base: &config::Config,
    allowed_tools: &[String],
    command_policy: &shared::command_policy::CommandPolicy,
    network_policy: shared::command_policy::NetworkPolicy,
    max_iterations: Option<i64>,
    builtin_tool_names: &[&'static str],
) -> config::Config {
    let allowed = allowed_tools.iter().cloned().collect::<HashSet<_>>();
    let mut scoped = base.clone();
    // Scoped runs use their own allowlists, never the chat delegation default.
    scoped.swarm.default_on = false;
    scoped.tools.disabled = builtin_tool_names
        .iter()
        .filter(|name| !allowed.contains(**name))
        .map(|name| (*name).to_string())
        .collect();
    // Domain tools (benchmark trio, `router_probe`, `canvas`, `recall`,
    // `summarize`) register by feature flag, not `register_builtins`, so the
    // child's allowlist must hold them out by name too — a scoped surface is
    // exactly `allowed_tools`, nothing registered-but-unlisted. With the
    // domain gate then forced off, every REMAINING registered domain tool
    // rides without keyword/persisted admission (a task's prompt says "call
    // router_probe"; it must not depend on phrasing satisfying the
    // classifier). `build_generation` skips disabled domain tools at
    // registration, so the scoped config fully owns the surface.
    for tool in shared::types::DOMAIN_TOOLS {
        if !allowed.contains(tool.name) {
            scoped.tools.disabled.push(tool.name.to_string());
        }
    }
    scoped.agent.loop_config.domain_tools_on_demand = false;
    scoped.security.command_policy = command_policy.clone();
    scoped.security.network_policy = network_policy;
    scoped.security.approved_command_prefixes.clear();
    if let Some(turns) = max_iterations.filter(|&n| n >= 1) {
        scoped.agent.loop_config.max_turns = turns as usize;
        scoped.agent.max_iterations = turns as usize;
    }
    scoped
}

/// Build the per-run scoped config for a benchmark task: the shared harness
/// surface ([`scoped_harness_config`]), then the cell's hermeticity set —
/// posture, instruction tiers, skills roots, background jobs, MCP, goal mode —
/// the skill-load allowlist, and approval forced off. A pure
/// `config::Config` transform — no `AgentPool`/`ManagedAgent` fields touched.
///
/// `max_iterations` is the task's declared OxLoop turn budget. When `Some(n)`
/// with `n >= 1`, it overrides the provider's `behavior.max_iterations` so the
/// task — not the provider profile — decides how many turns the agent gets.
/// `None` leaves the provider default in place. Benchmarks default to 2 turns
/// (one to act, one to read the result and stop cleanly); capping it here is
/// what keeps a looping task from burning minutes on a slow provider.
#[allow(clippy::too_many_arguments)]
pub(super) fn scoped_benchmark_config(
    base: &config::Config,
    allowed_tools: &[String],
    allowed_skills: &[String],
    additional_write_roots: &[String],
    hermetic_instructions: bool,
    command_policy: &shared::command_policy::CommandPolicy,
    network_policy: shared::command_policy::NetworkPolicy,
    max_iterations: Option<i64>,
    builtin_tool_names: &[&'static str],
    has_attachments: bool,
    allow_tools_on_image_turns: bool,
) -> config::Config {
    let mut scoped = scoped_harness_config(
        base,
        allowed_tools,
        command_policy,
        network_policy,
        max_iterations,
        builtin_tool_names,
    );
    let allowed = allowed_tools.iter().cloned().collect::<HashSet<_>>();
    // Per-task scratch roots widen the cell's sandbox write jail beyond its
    // isolated workspace. Same normalization the operator's own
    // `additional_workspaces` gets — absolute, traversal-free, and never
    // overlapping masked operator state — so an author cannot grant a cell
    // write access to credentials. A root that fails here (env-dependent
    // masked overlap the save-time structural check cannot see) is dropped
    // with a warning rather than failing the cell: the cell then behaves
    // exactly as it would have without the field.
    match config::normalize_additional_workspaces(
        additional_write_roots,
        &config::masked_state_dir_candidates(),
    ) {
        Ok(roots) => {
            for root in roots {
                scoped
                    .agent
                    .additional_workspaces
                    .push(root.to_string_lossy().into_owned());
            }
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "benchmark task additional_write_roots rejected at scoping; \
                 cell runs with the workspace-only sandbox"
            );
        }
    }
    // Scored cells run trusted: an eval harness measures the model's
    // unprompted behavior, so the interactive posture default (and any
    // operator override riding the base config) never gates a cell's
    // gates — the advisory ladder and diagnostics remain, holds do not.
    scoped.agent.loop_config.posture = config::Posture::Trusted;
    // Compaction stays hermetic too: the archive strategy writes context
    // dumps into the session workspace, and a scored cell's workspace is an
    // isolated fixture — archive files would surface in the reconciliation
    // diff and any file-state verification. Pin the deterministic digest;
    // the fixture must end exactly as the model left it.
    scoped.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    // Benchmarks run on isolated workspace fixtures; never let the operator's
    // user-level or bundled skills leak into a scored run. Reset the
    // runtime-resolved multi-scope roots so discovery stays workspace-only.
    scoped.agent.loop_config.skills_user_root = None;
    scoped.agent.loop_config.skills_bundled_root = None;
    // Same hermeticity for the agents.md user instruction tier: a scored run
    // must not inherit the operator's ~/.agents/AGENTS.md conventions.
    scoped.agent.loop_config.user_instructions_file = None;
    // And for the ancestor tier, on EVERY cell: a workspace-fixture cell's
    // isolated workspace is typically a detached worktree of the host repo,
    // and the ancestor walk from the fixture directory up to that worktree's
    // toplevel reads the host repo's own root AGENTS.md — the operator's
    // repo conventions steering the run being measured. The fixture's own
    // root/nested files stay (workspace tiers below): an AGENTS.md inside
    // the fixture directory is fixture content.
    scoped.agent.loop_config.ancestor_instruction_files = false;
    // And for the operator persona: the scored run measures the model, not
    // the operator's voice — persona state is stripped with the user tier.
    scoped.agent.loop_config.persona = None;
    scoped.agent.loop_config.persona_user_root = None;
    scoped.agent.loop_config.persona_bundled_root = None;
    // And for cells whose fixture is the configured workspace itself
    // (`fixture_kind = "inline"`): the workspace-derived instruction tiers
    // (repo ancestors, root file, nested walk) plus the on-demand mid-run
    // injection are the operator's live repo conventions, not the construct
    // being measured — the same leak the user tier guard closes, one tier
    // down. Fixture-backed cells (`fixture_kind = "workspace"`) keep every
    // tier: an AGENTS.md inside the fixture directory is fixture content.
    if hermetic_instructions {
        scoped.agent.loop_config.workspace_instruction_files = false;
        scoped.agent.loop_config.nested_instruction_injection = false;
    }
    // Background jobs stay out of scored runs entirely: a job outliving its
    // cell would corrupt the receipt's `git diff HEAD` capture and could
    // straggle into a later cell. The launch tool rejects `background: true`
    // with a model-visible denial when the flag is off.
    scoped.agent.loop_config.background_jobs = false;
    // A scored cell never overlaps its read calls: duration and tokens/sec are
    // scorecard-adjacent numbers, and a wave moves wall clock without moving
    // tokens, so two runs at different widths would not be comparable. The
    // ordered walk is the cell's shape.
    scoped.agent.loop_config.parallel_tool_call_width = 1;
    // MCP servers stay out of scored runs entirely — a scored run must never
    // spawn an operator's external MCP server or see its tools (the same
    // hermeticity line as the user instruction tier). The section off-switch
    // is the established mechanism here; the exact-allowlist catalog filter
    // at the process_benchmark_message call site is the belt this braces.
    scoped.mcp.enabled = false;
    scoped.mcp.servers.clear();
    // Goal mode stays out of scored runs entirely: no `goal_read` on the
    // scoped surface, no continuation, no completion verification — the
    // benchmark harness, not a goal loop, owns what a scored run does.
    scoped.goal.enabled = false;
    scoped.goal.continuation_enabled = false;
    scoped.goal.verify_enabled = false;
    // Belt alongside the section off-switch: `goal_read` is a core-surface
    // tool, so it needs a name-level disable too — a scoped surface is
    // exactly `allowed_tools`, nothing registered-but-unlisted.
    scoped.tools.disabled.push("goal_read".to_string());
    // A vision or audio benchmark task (inline attachments) reaches the model
    // only when the matching `agent.inline_*` gate is on — otherwise the agent
    // rejects the attachment outright. Force both on for any task that carries
    // attachments so an authored media task is not defeated by a text-only
    // default config; the gates are per-medium, so turning an image on cannot
    // hide an audio clip (and vice versa).
    if has_attachments {
        scoped.agent.inline_images = true;
        scoped.agent.inline_audio = true;
    }
    // An agentic-vision task carries an image AND needs tools. The per-task
    // column (SQLite `benchmark_tasks`, default 0) rides the runtime-scoped
    // field here, so a scored cell's pure-vision opt-out is the one place the
    // surface drops — interactive runs always keep it.
    scoped.agent.allow_tools_on_image_turns = allow_tools_on_image_turns;
    // `skill_load` hard-errors on the benchmark channel unless an explicit
    // allowlist override is present. Always inject one when the tool is enabled,
    // even an empty list, so a task that enables skill_load without naming
    // skills loads nothing instead of failing on every call.
    if allowed.contains("skill_load") {
        scoped.tools.overrides.insert(
            "skill_load".to_string(),
            std::iter::once((
                "allowed_skills".to_string(),
                serde_json::Value::Array(
                    allowed_skills
                        .iter()
                        .map(|name| serde_json::Value::String(name.clone()))
                        .collect(),
                ),
            ))
            .collect(),
        );
    }
    // Benchmarks run unattended — same intent as the former `command_approval
    // = Never`. Writes inside the isolated benchmark workspace are automatic,
    // and there is no human in the loop to approve a stop.
    scoped.security.approval_policy = config::ApprovalPolicy::Unattended;
    scoped
}

/// Build a scoped config for a Grug Swarm child agent. It takes the shared
/// harness surface ([`scoped_harness_config`]) and, unlike
/// [`scoped_benchmark_config`], keeps the operator's approval policy from the
/// per-run choice (`prompt` | `workspace` | `unattended`) instead of forcing
/// `Unattended`. The operator's `command_policy` and `network_policy` are still
/// copied verbatim — `unattended` skips the approval stop but never expands
/// what commands are allowed.
#[allow(clippy::too_many_arguments)]
pub(super) fn scoped_swarm_config(
    base: &config::Config,
    allowed_tools: &[String],
    command_policy: &shared::command_policy::CommandPolicy,
    network_policy: shared::command_policy::NetworkPolicy,
    approval_policy: config::ApprovalPolicy,
    max_iterations: Option<i64>,
    builtin_tool_names: &[&'static str],
    sandbox_mode: Option<&str>,
) -> config::Config {
    let mut scoped = scoped_harness_config(
        base,
        allowed_tools,
        command_policy,
        network_policy,
        max_iterations,
        builtin_tool_names,
    );
    // The per-run approval mode — NOT forced to Unattended. In `unattended`,
    // the process_exec tool still gates on command_policy BEFORE the approval
    // check, so a command absent from the policy is blocked regardless.
    scoped.security.approval_policy = approval_policy;
    // Small-Brain children pin the wire cap to the built-in floor. The "auto"
    // sentinel scales the cap up with a wide model window, and a child that
    // inherits that ceiling spends its budget reading build logs instead of
    // working (live: 825k tokens across 38 calls on a four-mode crate —
    // ~21.7k tokens per call). A child's task is bounded, so its tool output is
    // too; the untruncated text still lands in the spool the model can read on
    // demand. Operator pins below the floor still win.
    scoped.agent.max_tool_output_chars = scoped
        .agent
        .max_tool_output_chars
        .min(config::DEFAULT_MAX_TOOL_OUTPUT_CHARS);
    scoped.agent.loop_config.turn_text_char_cap =
        shared::output_guard::effective_text_cap(scoped.agent.loop_config.turn_text_char_cap)
            .min(shared::output_guard::DEFAULT_TURN_TEXT_CHAR_CAP);
    // A parent model-turn watchdog must not end a delegated task.
    scoped.agent.loop_config.max_turn_seconds = None;
    // P2a: the operator's per-launch child sandbox override. Only the launch
    // path can set it, and only alongside `unattended` (validated there), so
    // a child with host-exec also skips per-action approvals — the chat Full
    // Access composition, scoped to this run's children. A confined mode is
    // honored too: that is how an explicit `read_only`/`workspace_write` seat
    // stays jailed even when the base config is itself full-access. Anything
    // unrecognized (and `off`, which is never a child mode) keeps the
    // operator's configured mode.
    if let Some(mode) = sandbox_mode {
        scoped.security.sandbox_mode = match mode {
            "full-access" => config::SandboxMode::FullAccess,
            "all" => config::SandboxMode::All,
            "non-main" | "nonmain" => config::SandboxMode::NonMain,
            _ => scoped.security.sandbox_mode,
        };
    }
    // A confined child has no network, so a dependency fetch cannot work:
    // cargo's own retry ladder would burn child turns on DNS failures before
    // the build ever starts. Make it fail fast and resolve from the local
    // registry cache instead. Only for a confined child — a full-access seat
    // runs on the host path where the fetch works, and an armed one keeps it
    // too — and an operator-declared value always wins.
    let full_access_seat = sandbox_mode == Some("full-access");
    if !network_policy.enabled && !full_access_seat {
        scoped
            .security
            .extra_child_env
            .entry("CARGO_NET_OFFLINE".to_string())
            .or_insert_with(|| "true".to_string());
    }
    scoped
}

/// The consult variant of the scoped child config: identical scoping to
/// [`scoped_swarm_config`] except it retains the model-turn watchdog and
/// forces the tool-use policy to `Auto`.
///
/// R31: a consult is advisory, not an execution task. The consult-task
/// template owns the answer contract ("Answer the question directly.
/// Investigate the workspace as needed"), and a profile's opt-in
/// `required_for_workspace_tasks` policy classifies the
/// template's own text as a workspace action — a consult child must never
/// get the contract line or the tool-required hold for answering a
/// conceptual question in prose. A swarm child keeps the inherited policy:
/// its task IS an execution task, and finishing without a concrete action is
/// the outcome the hold exists to challenge.
pub(super) fn scoped_consult_config(
    base: &config::Config,
    allowed_tools: &[String],
    command_policy: &shared::command_policy::CommandPolicy,
    network_policy: shared::command_policy::NetworkPolicy,
    approval_policy: config::ApprovalPolicy,
    max_iterations: Option<i64>,
    builtin_tool_names: &[&'static str],
) -> config::Config {
    let mut scoped = scoped_swarm_config(
        base,
        allowed_tools,
        command_policy,
        network_policy,
        approval_policy,
        max_iterations,
        builtin_tool_names,
        // Consult children never get the sandbox override — a reach-up is
        // advisory and inherits the operator's configured sandbox.
        None,
    );
    scoped.agent.tool_use_policy = llm_providers::ToolUsePolicy::Auto;
    scoped.agent.loop_config.max_turn_seconds = base.agent.loop_config.max_turn_seconds;
    scoped
}

pub(super) fn provider_label(
    base_url: &str,
    provider_type: ProviderType,
    api_mode: ApiMode,
) -> String {
    let url = base_url.to_lowercase();
    let is_localhost = url.contains("localhost") || url.contains("127.0.0.1");
    match api_mode {
        ApiMode::ChatCompletions => {
            if is_localhost || provider_type == ProviderType::Local {
                "local (openai_compatible)".to_string()
            } else {
                "openai_compatible".to_string()
            }
        }
        ApiMode::Responses => "openai_responses".to_string(),
        ApiMode::Disabled => "disabled".to_string(),
    }
}

pub(super) fn model_route_score(model: &str, task: RouteTask) -> i32 {
    let model = model.to_lowercase();
    let strong = contains_any(
        &model,
        &[
            "gpt-4",
            "gpt-5",
            "qwen3-32",
            "qwen3-coder",
            "coder",
            "large",
        ],
    );
    let small = contains_any(&model, &["0.5b", "0.8b", "1.5b", "3b", "mini", "small"]);
    match task {
        RouteTask::QuickChat if small => 8,
        RouteTask::Planning | RouteTask::LongContext if strong => 18,
        // Vision selection is driven by the declared `ProviderConfig::vision`
        // capability in `route_score`, not by guessing from the model name — a
        // substring heuristic mis-routes real vision models whose names don't
        // contain "vision"/"vl"/"omni"/"4o" and falsely flatters names that do.
        RouteTask::Vision => 0,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_response_exhaustion_is_fallback_eligible() {
        // The runner's terminal empty-response error (a goal
        // continuation should fail over from a dead opencode profile instead of
        // dying with the fleet's other Bigs healthy).
        let error = Error::Llm("Provider returned an empty response after 2 retries".to_string());
        assert!(fallback_eligible(&error));
    }

    #[test]
    fn shape_and_auth_failures_fail_over_instead_of_dying() {
        // A multimodal request routed at a text-only endpoint 404s with the
        // aggregator's capability refusal (a run dies on it even with
        // every other roster member healthy)…
        let error = Error::Llm(
            "HTTP error: 404 Not Found: {\"error\":{\"message\":\"No endpoints found that \
             support image input\"}}"
                .to_string(),
        );
        assert!(fallback_eligible(&error));
        // …and a profile's own bad key (step-5's 401 streak) is that
        // profile's problem, not the task's.
        assert!(fallback_eligible(&Error::Llm(
            "HTTP error: 401 Unauthorized: {\"error\":{\"type\":\"server_error\"}}".to_string()
        )));
    }

    #[test]
    fn auth_and_tool_errors_stay_ineligible() {
        assert!(!fallback_eligible(&Error::Auth("bad key".to_string())));
        assert!(!fallback_eligible(&Error::Tool("no such tool".to_string())));
        assert!(!fallback_eligible(&Error::Llm(
            "invalid request: model not found".to_string()
        )));
    }

    #[test]
    fn question_with_keyword_mentions_is_quick_chat() {
        // The live E2E repro: a recap ask mentioning "test" was
        // classified Planning, and the tool-required enforcement hard-failed
        // the provider's correct prose answer as an llm_error.
        let message = "Bypass stomp is clean in my DAW now, nice work. For my build notes: \
                       what exactly did you change for the click-free bypass, and how does \
                       the new test prove it? Short version is fine.";
        assert_eq!(RouteTask::classify(message, false), RouteTask::QuickChat);
    }

    #[test]
    fn imperative_questions_stay_planning() {
        assert_eq!(
            RouteTask::classify("can you fix the failing test in the workspace?", false),
            RouteTask::Planning
        );
    }

    #[test]
    fn non_question_keyword_hits_stay_planning() {
        // The existing enforcement pin's shape: no '?', imperative build ask.
        assert_eq!(
            RouteTask::classify("Build a new project in this workspace", false),
            RouteTask::Planning
        );
    }

    #[test]
    fn long_context_and_vision_outrank_the_question_guard() {
        let long = format!("what is this? {}", "x".repeat(9_000));
        assert_eq!(RouteTask::classify(&long, false), RouteTask::LongContext);
        assert_eq!(
            RouteTask::classify("what is this?", true),
            RouteTask::Vision
        );
    }

    #[test]
    fn the_scoped_harness_surface_is_one_derivation_for_cells_and_children() {
        // A scored cell and a swarm child scope their surface the same way —
        // one derivation, one comment, one rule. Each launch kind layers only
        // its own delta on top: a cell is hermetic and unattended, a child
        // keeps the operator's approval policy, tiers, jobs, MCP and goal.
        let base = config::Config::default();
        // Arm MCP on the base config so the cell's force-off is observable.
        let base = config::Config {
            mcp: config::McpConfig {
                enabled: true,
                ..Default::default()
            },
            ..base
        };
        let allowed: Vec<String> = ["read", "grep", "glob"]
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let builtin_tools = ["read", "grep", "glob", "process_exec", "web_search"];
        let command_policy = shared::command_policy::CommandPolicy::default();
        let network_policy = shared::command_policy::NetworkPolicy::default();
        let cell = scoped_benchmark_config(
            &base,
            &allowed,
            &[],
            &[],
            false,
            &command_policy,
            network_policy,
            Some(3),
            &builtin_tools,
            false,
            false,
        );
        let child = scoped_swarm_config(
            &base,
            &allowed,
            &command_policy,
            network_policy,
            config::ApprovalPolicy::Workspace,
            Some(3),
            &builtin_tools,
            None,
        );
        // The shared derivation: the surface is exactly the allowlist, under
        // the run's own policy, with the task's turn budget winning. The
        // cell's one surface delta is its `goal_read` belt — everything else
        // the two launch kinds derive is the same derivation.
        let mut cell_disabled = cell.tools.disabled.clone();
        cell_disabled.retain(|name| name != "goal_read");
        cell_disabled.sort();
        let mut child_disabled = child.tools.disabled.clone();
        child_disabled.sort();
        assert_eq!(cell_disabled, child_disabled);
        assert_eq!(cell.security.command_policy, child.security.command_policy);
        assert_eq!(cell.security.network_policy, child.security.network_policy);
        assert!(cell.security.approved_command_prefixes.is_empty());
        assert!(child.security.approved_command_prefixes.is_empty());
        assert!(!cell.agent.loop_config.domain_tools_on_demand);
        assert!(!child.agent.loop_config.domain_tools_on_demand);
        assert_eq!(cell.agent.max_iterations, 3);
        assert_eq!(child.agent.max_iterations, 3);
        assert_eq!(cell.agent.loop_config.max_turns, 3);
        assert_eq!(child.agent.loop_config.max_turns, 3);
        assert!(cell
            .tools
            .disabled
            .iter()
            .any(|name| name == "process_exec"));
        // The cell's own deltas: hermetic + unattended.
        assert_eq!(cell.agent.loop_config.posture, config::Posture::Trusted);
        assert_eq!(
            cell.security.approval_policy,
            config::ApprovalPolicy::Unattended
        );
        assert!(!cell.agent.loop_config.background_jobs);
        assert!(!cell.mcp.enabled);
        assert!(!cell.goal.enabled);
        assert!(cell.tools.disabled.iter().any(|name| name == "goal_read"));
        // The child's own deltas: the operator's mode and surfaces ride.
        assert_eq!(
            child.security.approval_policy,
            config::ApprovalPolicy::Workspace
        );
        assert!(child.agent.loop_config.background_jobs);
        assert!(child.mcp.enabled);
        assert!(child.goal.enabled);
        assert!(!child.tools.disabled.iter().any(|name| name == "goal_read"));
    }

    #[test]
    fn a_confined_childs_command_policy_is_the_operators_and_never_wider() {
        // F3 charged confined children with a deny-all policy. The child config
        // never invents one: `scoped_harness_config` copies the operator's
        // verbatim, and swarm dispatch supplies `AgentPool::execution_policies`,
        // so the shipped default — which admits read-only probes — reaches the
        // child intact, and an operator who declares nothing keeps nothing.
        let base = config::Config::default();
        let operator = base.security.command_policy.clone();
        println!("operator policy rules: {}", operator.0.len());
        assert!(
            !operator.0.is_empty(),
            "the shipped default is not deny-all"
        );
        assert!(
            operator
                .matching_rule("git", &["--version".to_string()])
                .is_some(),
            "a confined child can run the version probe that used to cost turns"
        );

        let child = scoped_swarm_config(
            &base,
            &["read".to_string(), "process_exec".to_string()],
            &operator,
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            Some(3),
            &["read", "process_exec"],
            Some("all"),
        );
        println!(
            "child policy rules: {}",
            child.security.command_policy.0.len()
        );
        for rule in &child.security.command_policy.0 {
            assert!(
                operator.0.iter().any(|parent| parent == rule),
                "child rule {rule:?} is not in the parent policy"
            );
        }

        let empty_child = scoped_swarm_config(
            &base,
            &["process_exec".to_string()],
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            &["process_exec"],
            Some("all"),
        );
        assert!(
            empty_child.security.command_policy.0.is_empty(),
            "an empty parent policy stays empty — a child never widens"
        );
    }

    #[test]
    fn a_confined_swarm_child_is_told_to_build_offline() {
        // A child sandbox has no network, so cargo's fetch path can only burn
        // turns on DNS failures before the build starts. The scoped child
        // config asks cargo to resolve from the local cache instead — and
        // leaves an operator's explicit value alone.
        let base = config::Config::default();
        let allowed = vec!["read".to_string(), "process_exec".to_string()];
        let builtin_tools = ["read", "process_exec"];
        let confined = scoped_swarm_config(
            &base,
            &allowed,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Workspace,
            Some(3),
            &builtin_tools,
            None,
        );
        assert_eq!(
            confined.security.extra_child_env.get("CARGO_NET_OFFLINE"),
            Some(&"true".to_string()),
            "a confined child builds offline"
        );

        let mut networked_base = config::Config::default();
        networked_base
            .security
            .extra_child_env
            .insert("CARGO_NET_OFFLINE".to_string(), "false".to_string());
        let armed = scoped_swarm_config(
            &networked_base,
            &allowed,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy { enabled: true },
            config::ApprovalPolicy::Workspace,
            Some(3),
            &builtin_tools,
            None,
        );
        assert_eq!(
            armed.security.extra_child_env.get("CARGO_NET_OFFLINE"),
            Some(&"false".to_string()),
            "an armed child keeps cargo's own path, and an operator value wins"
        );
    }

    #[test]
    fn a_swarm_child_pins_its_tool_output_cap() {
        // Children inherit the "auto" cap, which scales up with a wide model
        // window. A child that inherits that ceiling spends its budget reading
        // build logs instead of working (live: 825k tokens over 38 calls on a
        // four-mode crate, ~21.7k tokens per call). The scoped child config
        // pins the built-in floor — the untruncated text is still spooled —
        // and a tighter operator pin still wins.
        let command_policy = shared::command_policy::CommandPolicy::default();
        let base = config::Config::default();
        assert_eq!(
            base.agent.max_tool_output_chars,
            config::DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            "precondition: the base config rides the auto sentinel"
        );
        let scoped = scoped_swarm_config(
            &base,
            &[],
            &command_policy,
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Workspace,
            None,
            &[],
            None,
        );
        assert_eq!(
            scoped.agent.max_tool_output_chars,
            config::DEFAULT_MAX_TOOL_OUTPUT_CHARS
        );

        let mut tight_base = config::Config::default();
        tight_base.agent.max_tool_output_chars = 2_000;
        let tight = scoped_swarm_config(
            &tight_base,
            &[],
            &command_policy,
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Workspace,
            None,
            &[],
            None,
        );
        assert_eq!(
            tight.agent.max_tool_output_chars, 2_000,
            "an operator pin below the floor still wins"
        );
    }

    #[test]
    fn a_full_access_swarm_child_keeps_cargos_real_fetch_path() {
        // The offline pin exists because a confined child has no network. A
        // full-access seat runs on the host path where the fetch works, so it
        // must not be told to build offline — and it must actually carry the
        // sandbox that host path needs.
        let base = config::Config::default();
        let scoped = scoped_swarm_config(
            &base,
            &[],
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            &[],
            Some("full-access"),
        );
        assert_eq!(
            scoped.security.sandbox_mode,
            config::SandboxMode::FullAccess,
            "the child seat carries the parent's sandbox"
        );
        assert!(
            !scoped
                .security
                .extra_child_env
                .contains_key("CARGO_NET_OFFLINE"),
            "a full-access child keeps cargo's real fetch path"
        );
    }

    #[test]
    fn scoped_benchmark_config_disables_background_jobs() {
        // A job outliving its cell would corrupt the receipt's
        // `git diff HEAD` capture and could straggle into a later cell —
        // the scoped config force-disables launches so `background: true`
        // is a model-visible denial inside any scored run.
        let base = config::Config::default();
        assert!(base.agent.loop_config.background_jobs);
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[],
            false,
            false,
        );
        assert_eq!(scoped.agent.loop_config.parallel_tool_call_width, 1);
        assert!(!scoped.agent.loop_config.background_jobs);
    }

    #[test]
    fn scoped_benchmark_config_opens_both_inline_media_gates() {
        // A media task reaches the model only when the matching gate is on.
        // An operator whose config is text-only must not be able to defeat an
        // authored cell — and opening the image gate must never leave an audio
        // attachment refused, because the two gates are independent.
        let mut base = config::Config::default();
        base.agent.inline_images = false;
        base.agent.inline_audio = false;
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[],
            true,
            false,
        );
        assert!(scoped.agent.inline_images);
        assert!(scoped.agent.inline_audio);

        // No attachments: the operator's gates stay exactly as configured.
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[],
            false,
            false,
        );
        assert!(!scoped.agent.inline_images);
        assert!(!scoped.agent.inline_audio);
    }

    #[test]
    fn scoped_benchmark_config_pins_posture_trusted() {
        // Scored cells measure unprompted model behavior: the scoped
        // config pins trusted even when the operator's base config and
        // session default say otherwise.
        let mut base = config::Config::default();
        base.agent.loop_config.posture = config::Posture::Handholding;
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[],
            false,
            false,
        );
        assert_eq!(scoped.agent.loop_config.posture, config::Posture::Trusted);
    }

    #[test]
    fn scoped_benchmark_config_honors_clean_additional_write_roots() {
        // A per-task scratch root lands in the scoped sandbox's write roots
        // alongside the cell workspace.
        let base = config::Config::default();
        let scratch = std::env::temp_dir().join("oxagent-scoped-roots-allowed");
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[scratch.to_string_lossy().into_owned()],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[],
            false,
            false,
        );
        assert!(
            scoped
                .agent
                .additional_workspaces
                .iter()
                .any(|path| path.ends_with("oxagent-scoped-roots-allowed")),
            "the clean scratch root must reach the scoped sandbox: {:?}",
            scoped.agent.additional_workspaces
        );
    }

    #[test]
    fn scoped_benchmark_config_drops_roots_over_masked_state() {
        // A root declared over masked operator state is dropped at scoping
        // (with a warning), so the cell runs with the workspace-only sandbox
        // it would have had without the field — credentials never gain a
        // benchmark cell's write access.
        let base = config::Config::default();
        let masked_root = config::masked_state_dir_candidates()
            .first()
            .map(|dir| dir.join("cell-escape"))
            .expect("masked state candidates resolve");
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[masked_root.to_string_lossy().into_owned()],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[],
            false,
            false,
        );
        assert!(
            scoped.agent.additional_workspaces.is_empty(),
            "a masked-overlapping root must not reach the sandbox: {:?}",
            scoped.agent.additional_workspaces
        );
    }

    #[test]
    fn scoped_benchmark_config_force_disables_goal_mode() {
        // Goal mode (§13 of the goal-mode design): scored runs stay hermetic —
        // no `goal_read` on the scoped surface, no continuation worker side
        // effects, no completion verification inside a benchmark cell.
        let base = config::Config::default();
        assert!(
            base.goal.enabled,
            "goal mode is on by default outside benchmark scope"
        );
        let scoped = scoped_benchmark_config(
            &base,
            &[],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[
                "read",
                "grep",
                "glob",
                "workspace_patch",
                "apply_patch",
                "process_exec",
                "skill_load",
                "todo",
                "update_plan",
                "enter_plan_mode",
                "web_fetch",
                "view_image",
            ],
            false,
            false,
        );
        assert!(
            !scoped.goal.enabled,
            "goal_read must not register and the goal surface must be off"
        );
        assert!(
            !scoped.goal.continuation_enabled,
            "no goal continuation inside a scored run"
        );
        assert!(
            !scoped.goal.verify_enabled,
            "no goal verification inside a scored run"
        );
        // The registered-but-unlisted belt: `goal_read` is held out by name
        // even if a future allowlist edit re-enables the section.
        assert!(
            scoped.tools.disabled.iter().any(|d| d == "goal_read"),
            "goal_read must be explicitly disabled in a scoped config that does not allow it"
        );
    }

    #[test]
    fn scoped_configs_admit_exactly_the_allowed_domain_tools() {
        // A scored suite that names `router_probe` in its prompt gets the
        // tool on its scoped surface (allowlisted) while the other domain
        // tools stay out — the domain gate off means "the allowlist
        // decided", never "everything rides".
        let base = config::Config::default();
        let scoped = scoped_benchmark_config(
            &base,
            &["router_probe".to_string()],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            None,
            &[
                "read",
                "grep",
                "glob",
                "workspace_patch",
                "apply_patch",
                "process_exec",
                "skill_load",
                "todo",
                "update_plan",
                "enter_plan_mode",
                "web_fetch",
                "view_image",
            ],
            false,
            false,
        );
        assert!(!scoped.tools.disabled.iter().any(|d| d == "router_probe"));
        for tool in shared::types::DOMAIN_TOOLS {
            if tool.name == "router_probe" {
                continue;
            }
            assert!(
                scoped.tools.disabled.iter().any(|d| d == tool.name),
                "{} must be disabled in a scoped config that does not allow it",
                tool.name
            );
        }
        assert!(
            !scoped.agent.loop_config.domain_tools_on_demand,
            "scoped children are allowlist-scoped, not admission-scoped"
        );

        // A swarm child (whose allowlist never names domain tools) holds them
        // all out, and the gate stays off so the allowlist remains the single
        // source of the surface.
        let scoped = scoped_swarm_config(
            &base,
            &["read".to_string(), "process_exec".to_string()],
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            &[
                "read",
                "grep",
                "glob",
                "workspace_patch",
                "apply_patch",
                "process_exec",
                "skill_load",
                "todo",
                "update_plan",
                "enter_plan_mode",
                "web_fetch",
                "view_image",
            ],
            None,
        );
        for tool in shared::types::DOMAIN_TOOLS {
            assert!(
                scoped.tools.disabled.iter().any(|d| d == tool.name),
                "swarm child must disable {}",
                tool.name
            );
        }
    }

    /// The hermeticity set is a measurement contract: a scored cell must not
    /// inherit the operator's personal surfaces, or every eval measures the
    /// operator's setup instead of the model. Each clause below is
    /// implemented in `scoped_benchmark_config`; a regression in any of them
    /// would change what every number in the harness means, silently. The
    /// runner-side half of the instruction-tier clause is pinned in the
    /// benchmarks crate (`hermetic_instructions_follows_fixture_kind`); this
    /// is the config half that test points at.
    #[test]
    fn scoped_benchmark_config_pins_the_personal_surface_leaks() {
        let mut base = operator_surfaces_config();
        base.swarm.default_on = true;
        let scoped = scoped_benchmark_config(
            &base,
            &["read".to_string()],
            &[],
            &[],
            true,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            Some(2),
            &["read", "grep", "glob"],
            false,
            false,
        );
        assert!(!scoped.swarm.default_on);
        // The MCP off-switch alone is not the contract: the server list must
        // be empty too, or the operator's external tools ride into the cell
        // the moment the section is re-enabled.
        assert!(!scoped.mcp.enabled);
        assert!(
            scoped.mcp.servers.is_empty(),
            "a scored cell must not carry the operator's MCP servers"
        );
        assert!(
            scoped.agent.loop_config.skills_user_root.is_none(),
            "the operator's personal skills must not reach a scored cell"
        );
        assert!(
            scoped.agent.loop_config.skills_bundled_root.is_none(),
            "the bundled skills root must not reach a scored cell"
        );
        assert!(
            scoped.agent.loop_config.user_instructions_file.is_none(),
            "the operator's user instruction tier must not reach a scored cell"
        );
        assert!(
            scoped.agent.loop_config.persona.is_none(),
            "the operator's persona must not reach a scored cell"
        );
        assert!(scoped.agent.loop_config.persona_user_root.is_none());
        assert!(scoped.agent.loop_config.persona_bundled_root.is_none());
        assert!(
            !scoped.agent.loop_config.workspace_instruction_files,
            "an inline cell must not inherit the workspace instruction tiers"
        );
        assert!(
            !scoped.agent.loop_config.ancestor_instruction_files,
            "an inline cell must not inherit the ancestor instruction tier"
        );
        assert!(
            !scoped.agent.loop_config.nested_instruction_injection,
            "an inline cell must not receive the mid-run instruction injection"
        );
    }

    /// The flag's polarity is half the contract: a fixture-backed cell
    /// (`fixture_kind = "workspace"`) KEEPS the workspace instruction tiers,
    /// because an AGENTS.md inside the fixture directory is fixture content —
    /// the thing the task is measuring. Stripping them there would measure a
    /// fixture with its own instructions removed. The ancestor tier is the
    /// exception: the fixture's isolated workspace is usually a detached
    /// worktree of the host repo, and walking above the fixture directory
    /// reaches that worktree's toplevel — the host repo's own root
    /// AGENTS.md, which is operator convention, not fixture content.
    #[test]
    fn a_fixture_backed_cell_keeps_the_workspace_instruction_tiers() {
        let base = operator_surfaces_config();
        let scoped = scoped_benchmark_config(
            &base,
            &["read".to_string()],
            &[],
            &[],
            false,
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            Some(2),
            &["read", "grep", "glob"],
            false,
            false,
        );
        assert!(
            scoped.agent.loop_config.workspace_instruction_files,
            "a fixture-backed cell keeps the workspace instruction tiers"
        );
        assert!(
            !scoped.agent.loop_config.ancestor_instruction_files,
            "a fixture-backed cell must not walk ancestors above the fixture: \
             the host repo's root AGENTS.md is operator convention, not fixture \
             content"
        );
        assert!(
            scoped.agent.loop_config.nested_instruction_injection,
            "a fixture-backed cell keeps the mid-run instruction injection"
        );
        // The operator's own surfaces stay out either way — the fixture's
        // content is the fixture's, not the operator's.
        assert!(scoped.agent.loop_config.user_instructions_file.is_none());
        assert!(scoped.agent.loop_config.persona.is_none());
        assert!(scoped.agent.loop_config.persona_user_root.is_none());
        assert!(scoped.agent.loop_config.persona_bundled_root.is_none());
        assert!(scoped.agent.loop_config.skills_user_root.is_none());
    }

    /// A base config carrying every operator surface a scored cell must not
    /// inherit: an MCP server, the user and bundled skills roots, the user
    /// instruction tier, and the workspace instruction tiers on.
    fn operator_surfaces_config() -> config::Config {
        let base = config::Config::default();
        config::Config {
            mcp: config::McpConfig {
                enabled: true,
                servers: std::collections::BTreeMap::from([(
                    "ops".to_string(),
                    config::McpServerConfig::default(),
                )]),
                ..Default::default()
            },
            agent: config::AgentConfig {
                loop_config: config::AgentLoopConfig {
                    skills_user_root: Some(std::path::PathBuf::from("/operator/skills")),
                    skills_bundled_root: Some(std::path::PathBuf::from("/operator/bundled")),
                    user_instructions_file: Some(std::path::PathBuf::from("/operator/AGENTS.md")),
                    persona: Some("operator-voice".to_string()),
                    persona_user_root: Some(std::path::PathBuf::from("/operator/personas")),
                    persona_bundled_root: Some(std::path::PathBuf::from(
                        "/operator/bundled-personas",
                    )),
                    workspace_instruction_files: true,
                    nested_instruction_injection: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..base
        }
    }
}
