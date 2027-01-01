use super::*;
use crate::runner::holds::HoldState;
use serde::{Deserialize, Serialize};

/// Context for building LLM messages
#[derive(Debug, Clone)]
pub(crate) struct Context {
    pub(crate) history: Vec<Message>,
    /// Compact summary of messages that fell outside the history window
    pub(crate) summary: String,
    /// The pinned session objective — the STABLE half of the session brief,
    /// injected ahead of history. Only `/goal` / PATCH write it (always
    /// locked), so it cannot churn the cached prefix.
    pub(crate) session_brief: String,
    /// Volatile session state (todos, work-state goal, checklist, guidance,
    /// alerts) injected AFTER history with `workspace_state` — these mutate
    /// mid-run (a todo update between iterations) and must never invalidate
    /// the cached history prefix beneath them.
    pub(crate) session_state: String,
    /// Deterministic local project context injected before tool selection
    pub(crate) workspace_brief: String,
    /// Volatile workspace state (git line, repo map, triggered skills)
    /// injected AFTER history — content that shifts between turns must not
    /// invalidate the cached history prefix below the brief.
    pub(crate) workspace_state: String,
    /// Named accounting for every section of injected workspace context, stable
    /// and volatile alike, in injection order. Purely observational: nothing
    /// reads it to decide what to inject, it exists so the usage report can say
    /// which of the brief's sections is expensive.
    pub(crate) brief_sections: Vec<BriefSectionUsage>,
    /// Absolute paths of the instruction files this build injected (user
    /// tier, ancestors, root, nested) — the seed for the runner's on-demand
    /// nested-instruction dedup set, so a file already in the brief is never
    /// injected again mid-run.
    pub(crate) instruction_paths: Vec<PathBuf>,
    /// The checkpoint projection used for this prompt, when one was available.
    pub(crate) checkpoint_id: Option<String>,
    pub(crate) checkpoint_details: ContextCheckpointDetails,
    /// True when this build cut history (a pressure/count trigger fired and
    /// the summarizer ran). `build_context` runs before the run's RunState
    /// exists at run start, so the runner lifts this onto the run record
    /// separately — the live pressure frames read the run record's flag.
    pub(crate) compacted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageInput {
    /// Image URL or data URI (e.g., "data:image/png;base64,iVBOR...")
    pub url: String,
    /// Optional detail level: "low", "high", or "auto"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One inline audio attachment resolved for the wire: base64 samples plus the
/// container they are in. The payload carries NO `data:` prefix — the
/// `input_audio` part takes raw base64, unlike an image's data URI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioInput {
    pub data: String,
    /// `wav` or `mp3` — the two containers `provider_audio_format` admits.
    pub format: String,
    /// The file's display name, for error messages that name what failed.
    pub name: String,
}

/// The media one send carries inline: images and audio resolved from its
/// attachments, kept apart because they reach the model through different wire
/// parts and different gates (an image makes a turn vision-only; audio does
/// not).
#[derive(Debug, Clone, Default)]
pub struct TurnMedia {
    pub images: Vec<ImageInput>,
    pub audio: Vec<AudioInput>,
}

impl TurnMedia {
    /// Whether this send carries any inline media — the only thing that
    /// decides text vs multimodal prompt for the turn.
    pub(crate) fn is_empty(&self) -> bool {
        self.images.is_empty() && self.audio.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentRouteContext {
    pub thread_id: SessionId,
    pub route_mode: String,
    pub requested_agent: Option<String>,
    pub selected_agent: String,
}

/// Per-turn generation overrides applied by producing a scoped provider copy
/// for the turn — the pooled provider is never mutated. The gateway resolves
/// the session-level temperature and reasoning-effort metadata keys once per
/// send and threads them through the fleet entry points in this struct; `None`
/// fields mean "keep the selected agent's configured default".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GenerationOverrides {
    pub temperature: Option<f32>,
    pub reasoning_effort: Option<shared::ReasoningEffort>,
}

impl GenerationOverrides {
    pub fn is_empty(&self) -> bool {
        self.temperature.is_none() && self.reasoning_effort.is_none()
    }
}

/// Immutable capabilities and lifecycle controls pinned to one agent run.
///
/// Runtime generations create these bindings at launch. The agent never reads
/// Swarm or Consult handles from process-global mutable state when bindings are
/// supplied, so a reload or a concurrent run cannot change extension behavior
/// halfway through a turn.
#[derive(Clone)]
pub struct RunBindings {
    pub run_id: String,
    pub generation_id: u64,
    pub cancellation: tokio_util::sync::CancellationToken,
    /// Operator pause state for this run (Command Center). The runner gates
    /// between iterations on this signal: a paused run stops after the
    /// in-flight model call and waits until resumed or cancelled.
    pub pause: Option<shared::supervisor::RunPauseSignal>,
    pub approval_broker: Option<Arc<dyn tools::ToolApprovalBroker>>,
    pub swarm: Option<Arc<dyn tools::SwarmOrchestrator>>,
    pub consult: Option<Arc<dyn tools::ConsultBroker>>,
    /// Optional live-router probe broker (when `[brain_router] enabled`).
    /// Threaded from `runtime::facade`; the `router_probe` tool reads it to
    /// route messages through the production engine (benchmark harness
    /// feature `"router_probe"`). `None` on runs that didn't wire it.
    pub router_probe: Option<Arc<dyn shared::brain_router::RouterProbeBroker>>,
    pub benchmark: Option<Arc<dyn tools::BenchmarkQueryBroker>>,
    /// Optional benchmark-control broker (when `features.benchmark_control` +
    /// `[benchmark_control] enabled`). Threaded from `runtime::facade`; `None`
    /// on runs that didn't wire it.
    pub benchmark_control: Option<Arc<dyn tools::BenchmarkControlBroker>>,
    /// Optional wave channel for Grug Swarm child runs. The orchestrator
    /// creates one shared board per wave (`[swarm] child_channel`) and binds
    /// the same handle into every child's bindings, so siblings exchange notes
    /// through the `swarm_channel` tool. `None` on non-child runs.
    pub wave_channel: Option<Arc<dyn tools::WaveChannel>>,
    /// Session-scoped "always allow" command-prefix grants (command-name
    /// arity), snapshotted from `runtime::ApprovalService` at run launch. The
    /// runner merges them into `ToolContext.approved_command_prefixes` so
    /// `command_is_approved` short-circuits the shell approval gate. Survives
    /// config reloads (the store is in RuntimeServices); the Agent-global
    /// one-shot `approved_prefix` list covers the resolving run itself.
    pub approved_command_prefixes: Vec<String>,
    /// Run-scoped approval policy (e.g. a swarm's `--approval unattended`,
    /// which must govern the planning turn too — not just the children the
    /// orchestrator spawns). Wins over the session's `oxagent.approval_policy`
    /// override for the duration of this run; never persisted. `None` on
    /// ordinary runs, which fall back to the session override → config.
    pub approval_policy_override: Option<config::ApprovalPolicy>,
    /// Clamp this run's tool sandbox to read-only for the WHOLE run — the
    /// plan-mode clamp mechanism (`ToolContext::plan_mode`), applied without
    /// arming the runner's plan-approval gate (a held final answer would park
    /// a child that must return its digest). The one producer is a shared-tree
    /// `grug_agent` child (`access: "read_only"` running on the parent's real
    /// workspace): the clamp is what makes a shared tree safe for a
    /// read-only child — `process_exec`'s workspace mount goes read-only and
    /// the full-access host path is blocked — instead of trusting the tool
    /// list. `false` everywhere else.
    pub sandbox_read_only: bool,
}

impl std::fmt::Debug for RunBindings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunBindings")
            .field("run_id", &self.run_id)
            .field("generation_id", &self.generation_id)
            .field("has_approval_broker", &self.approval_broker.is_some())
            .field("has_swarm", &self.swarm.is_some())
            .field("has_consult", &self.consult.is_some())
            .field("has_router_probe", &self.router_probe.is_some())
            .field("has_benchmark", &self.benchmark.is_some())
            .field("has_benchmark_control", &self.benchmark_control.is_some())
            .field("has_wave_channel", &self.wave_channel.is_some())
            .field("approval_policy_override", &self.approval_policy_override)
            .field("sandbox_read_only", &self.sandbox_read_only)
            .finish()
    }
}

/// Estimated prompt usage for a single prompt section.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextSectionUsage {
    /// Serialized character count used for the estimate.
    pub serialized_chars: usize,
    /// Approximate token count using serialized_chars / 4.
    pub estimated_tokens: usize,
    /// Number of messages or items represented by this section.
    pub message_count: usize,
}

/// One named slice of injected workspace context, carried alongside the
/// aggregate [`ContextSectionUsage`] slices.
///
/// `workspace_brief` and `workspace_state` answer *which half* of the injected
/// context is large. This answers *which section* — a workspace turn injects a
/// dozen of them (root line, manifests, the instruction tiers, skills
/// listing, repo map, listener probe, project memory) and only their sum was
/// ever visible, so an expensive section had no line item of its own.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BriefSectionUsage {
    /// Human-readable section name, stable across turns.
    pub name: String,
    /// Serialized character count of the injected text.
    pub serialized_chars: usize,
    /// Approximate token count using serialized_chars / 4.
    pub estimated_tokens: usize,
    /// Which cache class this section sits in: `stable` (before history, so it
    /// rides the cached prefix) or `volatile` (the post-history tail).
    pub cache_hint: String,
}

/// Estimated prompt usage for the first LLM request in a turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextUsageReport {
    pub session_id: SessionId,
    pub model: String,
    pub estimator: String,
    pub compact_mode: bool,
    pub includes_images: bool,
    pub max_history_window: usize,
    pub history_messages_total: usize,
    pub history_messages_included: usize,
    pub history_messages_summarized: usize,
    pub history_tool_messages_included: usize,
    pub history_tool_messages_truncated: usize,
    pub checkpoint_id: Option<String>,
    pub checkpoint_files_read: Vec<String>,
    pub checkpoint_files_modified: Vec<String>,
    pub prompt_message_count: usize,
    pub tool_count: usize,
    pub tool_names: Vec<String>,
    pub system_prompt: ContextSectionUsage,
    pub custom_system_prompt: ContextSectionUsage,
    pub history_summary: ContextSectionUsage,
    pub session_brief: ContextSectionUsage,
    pub workspace_brief: ContextSectionUsage,
    /// The volatile post-history tail — git line, repo map, triggered skills,
    /// the project-memory salience index. Counted apart from
    /// [`Self::workspace_brief`] rather than folded into it: the two are
    /// independently switchable (`[agent.loop] repo_map` / `project_memory`
    /// versus the instruction tiers), so a single "Briefs" number could not
    /// say which half grew, and the expensive half had no line item of its own.
    pub workspace_state: ContextSectionUsage,
    /// Every named section of injected workspace context, stable and volatile
    /// alike, in injection order. Per-section rather than per-half: the two
    /// aggregate slices above say which half of the brief is large, this says
    /// which of the dozen sections inside it is.
    pub brief_sections: Vec<BriefSectionUsage>,
    pub recent_history: ContextSectionUsage,
    /// The reasoning/chain-of-thought portion of recent history, broken out as
    /// its own category. A sub-component of `recent_history` (already counted in
    /// its `total_*` when reasoning is re-sent) — the breakdown view subtracts
    /// it from `recent_history` so slices stay additive. Zero when no prior
    /// turns produced reasoning or when re-send is disabled.
    pub reasoning: ContextSectionUsage,
    pub current_user: ContextSectionUsage,
    /// The tail of the served history a compaction preserves verbatim (the
    /// last `protect_last_n` compiled messages). A sub-component of
    /// `recent_history`; the breakdown subtracts nothing for it — it names
    /// the post-compaction floor: static surfaces + this slice + the current
    /// user message survive a compact, the summarized prefix does not.
    pub retained_window: ContextSectionUsage,
    pub tool_schemas: ContextSectionUsage,
    pub tool_policy: ContextSectionUsage,
    pub total_serialized_chars: usize,
    pub total_estimated_tokens: usize,
    /// The model's resolved context window (per-profile override → built-in
    /// model catalog → global `[agent.loop]` default). The meter's true
    /// denominator; see `AgentPool::runtime_config`.
    pub context_window_tokens: usize,
    /// The compaction budget: `effective_window_tokens(context_window_tokens,
    /// fallback_buffer_tokens) × compression_threshold`. What the meter's
    /// percentage and the donut's `used / budget` compare against.
    pub budget_tokens: usize,
    /// Provider-anchored total:
    /// `last_reported_prompt_tokens + (surface_now − sampled_surface)`, the
    /// message-surface estimate re-based on the provider's real tokenizer.
    /// `None` before the first provider usage report for the session — the
    /// heuristic `total_estimated_tokens` is the best number available.
    pub projected_total_tokens: Option<usize>,
    /// `"provider_anchored"` when `projected_total_tokens` is set, else
    /// `"heuristic"`.
    pub estimated_tokens_source: String,
}

/// The per-session usage anchor for pressure projection. Sampled when a
/// provider response reports
/// prompt-token usage: `reported_prompt_tokens` is what the provider's real
/// tokenizer charged for the request, `sampled_surface_tokens` is the
/// heuristic estimate of the same request's message surface. The meter's
/// projection is `reported + (surface_now − sampled)` — the provider's number
/// plus the heuristic surface's *movement* since the sample, so the chars/4
/// bias cancels instead of compounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UsageAnchor {
    pub reported_prompt_tokens: usize,
    pub sampled_surface_tokens: usize,
}

impl UsageAnchor {
    /// `max(0, pressureTokens + surfaceTokens − sampledSurfaceTokens)`. The
    /// clamp handles surface shrinkage (manual compaction, history truncation)
    /// until the next provider report re-anchors.
    pub(crate) fn project(&self, surface_now: usize) -> usize {
        (self.reported_prompt_tokens + surface_now).saturating_sub(self.sampled_surface_tokens)
    }
}

#[cfg(test)]
mod usage_anchor_tests {
    use super::UsageAnchor;

    #[test]
    fn projection_tracks_surface_growth_from_the_reported_base() {
        // Provider charged 9_000 real tokens for a request the heuristic
        // priced at 12_000 (chars/4 over-counts CJK ~2-3x). After 1_000
        // heuristic tokens of growth the projection is 9_000 + 1_000 — the
        // bias cancels instead of compounding.
        let anchor = UsageAnchor {
            reported_prompt_tokens: 9_000,
            sampled_surface_tokens: 12_000,
        };
        assert_eq!(anchor.project(13_000), 10_000);
    }

    #[test]
    fn projection_clamps_at_zero_when_the_surface_shrinks_hard() {
        // Manual compaction dropped the surface below the sample; never negative.
        let anchor = UsageAnchor {
            reported_prompt_tokens: 1_000,
            sampled_surface_tokens: 50_000,
        };
        assert_eq!(anchor.project(2_000), 0);
    }

    #[test]
    fn projection_absorbs_a_constant_tool_offset() {
        // The basis is messages-only while the provider's prompt tokens include
        // the wire `tools` field; the offset rides `reported` as a constant.
        let anchor = UsageAnchor {
            reported_prompt_tokens: 9_000,
            sampled_surface_tokens: 8_000,
        };
        assert_eq!(anchor.project(8_500), 9_500);
    }
}

/// The main agent struct that handles conversations
pub struct Agent {
    pub(crate) config: Arc<config::Config>,
    /// Live loop budget for provider-profile updates. The rest of the agent
    /// configuration is intentionally immutable after construction, but the
    /// iteration cap is safe to change between turns (and is read atomically
    /// by both streaming and non-streaming loops).
    pub(crate) max_iterations: Arc<AtomicUsize>,
    pub(crate) llm: Arc<dyn LLMProvider>,
    pub(crate) memory: Arc<Store>,
    pub(crate) tools: crate::tool_kernel::ToolKernel,
    pub(crate) cancellations: Arc<RwLock<HashMap<SessionId, Arc<AtomicBool>>>>,
    pub(crate) active_runs: Arc<RwLock<HashMap<SessionId, RunState>>>,
    pub(crate) oxloop_event_sink: Arc<RwLock<Option<OxLoopEventSink>>>,
    /// Fallback live-activity sink for a run whose caller supplies none — the
    /// benchmark cell, which has no request-scoped sink the way a chat send
    /// does. A per-run sink always wins; this slot only fills that gap, so it
    /// never displaces one concurrent chat turn's routing.
    pub(crate) shared_activity_sink: Arc<RwLock<Option<crate::activity::ActivitySink>>>,
    /// The `shadow_gates` decision provider: scores completions
    /// alongside the deterministic gates and records
    /// `oxloop.decision.shadow` — never acts, never gates. `None` when the
    /// slot is unbound or the build failed (gates behave exactly as before).
    pub(crate) shadow_decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
    pub(crate) runtime_approved_command_prefixes: Arc<RwLock<HashMap<SessionId, Vec<String>>>>,
    /// Per-session auto-compaction summary cache (the throttle for
    /// [`crate::compaction`]). Keyed by session id; the value records the
    /// older-prefix length the cached summary was built from so the runner
    /// can reuse it until the prefix has grown by
    /// `config.agent.loop_config.compaction_resummary_delta` messages. This
    /// caps the per-turn LLM cost of `compaction_strategy = "llm"` on
    /// long-horizon runs that re-enter auto-compaction every turn under
    /// sustained pressure. Unused when the strategy is `Preview`.
    pub(crate) compaction_cache: Arc<RwLock<HashMap<SessionId, CachedSummary>>>,
    /// Sessions with a background (overlapped) summarization task in flight.
    /// The overlap hides the summarizer latency: a stale cache
    /// entry is served for the current build while the fresh summary computes
    /// in the background, and the task only replaces the entry it was spawned
    /// from, so it can never clobber a newer summary or resurrect one for a
    /// deleted/reused session.
    pub(crate) inflight_summaries: Arc<RwLock<HashSet<SessionId>>>,
    /// Per-session watermark: the older-prefix message count at which the
    /// provider last refused the summarizer for exceeding ITS context limit
    /// ([`crate::compaction::SummaryKind::OverflowRefused`]). That refusal is
    /// deterministic in the request's size — an identically-sized re-attempt
    /// fails identically and only burns a multi-megabyte request — so while
    /// the history is at or past the watermark the summarizer is skipped and
    /// the digest served directly. A shrunk history (below the watermark)
    /// retries naturally, and a successful recap discharges the entry: either
    /// is evidence against a standing refusal. Cleared with
    /// `compaction_cache` on session delete.
    pub(crate) summary_overflow_refusals: Arc<RwLock<HashMap<SessionId, usize>>>,
    /// Per-session cached-prefix baseline:
    /// the `cached_input_tokens` the provider reported on the previous turn,
    /// recorded after each successful fetch. `build_context` subtracts it
    /// from the estimated history when `token_limit_scope` is
    /// `BodyAfterPrefix` to get the marginal (post-prefix) body. Keyed by
    /// session; cleared together with `compaction_cache` on session delete.
    pub(crate) cached_prefix_tokens: Arc<RwLock<HashMap<SessionId, usize>>>,
    /// Per-session usage anchor: the last
    /// provider-reported prompt tokens plus the heuristic estimate of the
    /// message surface that produced them. The pressure meter projects
    /// `reported + (surface_now − sampled)` so the estimate tracks the
    /// provider's real tokenizer between reports instead of drifting on the
    /// chars/4 bias (which over-counts CJK ~2-3×). Keyed by session; cleared
    /// alongside `cached_prefix_tokens`.
    pub(crate) usage_projection: Arc<RwLock<HashMap<SessionId, UsageAnchor>>>,
    /// Per-session live prompt frame: the report for the prompt a live run is
    /// carrying, refreshed every iteration so the meter prices what is actually
    /// on the wire. Absent between runs — an idle session's report is a fresh
    /// re-derivation, and is labelled as one.
    pub(crate) live_prompts: Arc<RwLock<HashMap<SessionId, ContextUsageReport>>>,
    /// Per-session background-process-job registries (`process_exec
    /// { background: true }` + `process_control`). Lazily created on first
    /// launch; removing an entry (session delete / id reuse) drops the
    /// registry, whose `Drop` group-kills anything still running — a session
    /// worker reset can never leak children.
    pub(crate) process_jobs: Arc<RwLock<HashMap<SessionId, Arc<tools::ProcessJobRegistry>>>>,
    /// Observed durations of this agent's own model calls (the per-iteration
    /// provider turns). The auto-compaction budget derives from this tail:
    /// a provider whose calls cannot land inside the constant 20 s budget
    /// gets a widened one (capped), and a provider beyond the cap gets no
    /// summarizer attempt at all — the digest is served directly instead of
    /// spending a call that cannot succeed. See [`crate::compaction`].
    pub(crate) summary_latency: crate::compaction::SummaryLatency,
}

/// Callback invoked on every OxLoop event. The sink receives a cheap
/// [`RunSnapshot`] (scalar run fields only — no history-Vec clone) plus the
/// event itself. See `RunSnapshot` for why this is not the full `RunState`.
/// Sink invoked after each OxLoop event is persisted. The third argument is
/// the persisted row's SQLite rowid — the session's replay cursor the gateway
/// stamps as the SSE frame id (`None` when the persist failed, making the
/// frame live-only).
pub type OxLoopEventSink = Arc<dyn Fn(RunSnapshot, OxLoopEvent, Option<i64>) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus {
    Running,
    Completed,
    Cancelled,
    MaxIterations,
    LlmError,
    /// A run that never reached a terminal state because the process driving it
    /// died (gateway crash/restart). Set by the startup recovery sweep, never by
    /// the live loop. Distinguished from [`Self::LlmError`]/failure so a UI can
    /// surface "interrupted — resume?" separately from "the model failed".
    Interrupted,
}

impl RunStatus {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::MaxIterations => "max_iterations",
            Self::LlmError => "llm_error",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone)]
pub struct IterationBudget {
    /// The run's turn ceiling. **Zero means no ceiling** — the operator's
    /// explicit opt-out, not a zero-length budget. The wall-clock watchdog
    /// (`[agent.loop] max_turn_seconds`) and the stall guards still bound an
    /// uncapped run; only the turn COUNT stops bounding it.
    max_turns: usize,
    used_turns: usize,
    /// The total allowance granted so far. Starts at `max_turns`; a
    /// [`Self::restart`] extends it — the iteration index (`used_turns`) is
    /// never rewound, because `agent_run_steps` is unique on
    /// `(run_id, iteration)`. A zero ceiling grants [`usize::MAX`], the same
    /// shape the comparison in [`Self::next`] already has, so an uncapped run
    /// takes no special branch there.
    granted: usize,
}

impl IterationBudget {
    pub(crate) fn new(max_turns: usize) -> Self {
        Self {
            max_turns,
            used_turns: 0,
            granted: Self::allowance(max_turns, 0),
        }
    }

    /// The allowance a run of `max_turns` starting at `used_turns` receives. A
    /// zero ceiling is unbounded, which the turn-count comparison represents as
    /// the largest representable allowance.
    fn allowance(max_turns: usize, used_turns: usize) -> usize {
        if max_turns == 0 {
            usize::MAX
        } else {
            used_turns.saturating_add(max_turns)
        }
    }

    /// Whether the run has a turn ceiling at all — the single predicate callers
    /// use before reporting a cap as a number.
    pub(crate) fn has_turn_cap(&self) -> bool {
        self.max_turns > 0
    }

    /// Turns left, or `None` for an uncapped run.
    pub(crate) fn remaining(&self) -> Option<usize> {
        self.has_turn_cap()
            .then(|| self.granted.saturating_sub(self.used_turns))
    }

    /// The total allowance this run was granted (a restart extends it), so a
    /// budget note quotes the ceiling the model is actually working against.
    /// Uncapped runs report 0.
    pub(crate) fn granted(&self) -> usize {
        if self.has_turn_cap() {
            self.granted
        } else {
            0
        }
    }

    pub(crate) fn next(&mut self) -> Option<usize> {
        (self.used_turns < self.granted).then(|| {
            let iteration = self.used_turns;
            self.used_turns += 1;
            iteration
        })
    }

    /// Refund one turn. Used when an iteration produced no model progress —
    /// specifically, a tool-argument parse error that was re-prompted and
    /// retried. Without the refund, a weak-tool-adherence model can burn its
    /// entire turn budget on parsing retries (the loop's `continue` runs after
    /// `next()` already incremented), leaving nothing for actual work. The
    /// `MAX_MALFORMED_TOOL_ARG_RETRIES` counter remains the real bound on
    /// retries; the refund only stops retries from consuming the budget.
    pub(crate) fn refund(&mut self) {
        if self.used_turns > 0 {
            self.used_turns -= 1;
        }
    }

    /// Grant a fresh allowance of the same `max_turns` — **from the current
    /// iteration index, never from zero**. Used when a plan-mode run's
    /// proposed plan is APPROVED: the investigation phase legitimately
    /// consumed the pre-approval budget (read-only exploration is how a good
    /// plan gets made), and the operator's approval is what authorizes the
    /// execution phase. Resuming with the leftovers — often zero — broke the
    /// investigate→plan→approve→execute contract: an approved plan ended
    /// `max_iterations` with zero edits and an "I did nothing" report
    /// . The gate fires at most once per run
    /// (`plan_mode_gate_fired`), so the restart cannot loop.
    ///
    /// The iteration index must stay monotonic per run: `agent_run_steps` is
    /// UNIQUE on `(run_id, iteration)`, and a from-zero reset made the
    /// post-approval steps collide with the stored pre-approval ones inside
    /// `record_agent_run`'s terminal transaction — the failed audit took the
    /// run-row finalization down with it, leaving a `running` zombie the
    /// reaper then mislabeled `interrupted`.
    pub(crate) fn restart(&mut self) {
        self.granted = Self::allowance(self.max_turns, self.used_turns);
    }

    pub(crate) fn used_turns(&self) -> usize {
        self.used_turns
    }

    pub(crate) fn max_turns(&self) -> usize {
        self.max_turns
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStep {
    pub iteration: usize,
    pub llm_content: String,
    pub finish_reason: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_results: Vec<ToolResult>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub llm_reasoning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OxLoopEvent {
    pub name: String,
    pub iteration: Option<usize>,
    pub message: String,
    pub timestamp: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
}

impl OxLoopEvent {
    pub(crate) fn new(name: &str, iteration: Option<usize>, message: impl Into<String>) -> Self {
        Self {
            name: name.to_string(),
            iteration,
            message: message.into(),
            timestamp: Utc::now(),
            payload: None,
        }
    }

    pub(crate) fn with_payload(mut self, payload: serde_json::Value) -> Self {
        self.payload = Some(payload);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OxLoopTelemetry {
    pub estimated_prompt_tokens: usize,
    pub context_budget_tokens: usize,
    /// The resolved full context window backing `context_budget_tokens`
    /// (per-model: profile override → built-in catalog → global default).
    pub context_window_tokens: usize,
    pub context_pressure: f32,
    pub compressed_history_ratio: f32,
    pub protected_recent_messages: usize,
    pub summarized_messages: usize,
    pub tool_schema_count: usize,
}

impl OxLoopTelemetry {
    pub(crate) fn from_usage(
        config: &config::Config,
        usage: &ContextUsageReport,
        compression_threshold: f32,
    ) -> Self {
        // The budget is computed off the effective window (the configured
        // window minus the fallback buffer), so the meter and pressure nudges
        // reflect the context the *fallback* could carry, not just the
        // primary's real window.
        //
        // The window comes from the usage report, which already carries the
        // resolved per-model value (profile override → built-in catalog →
        // global default). Reading the global default here instead made every
        // live pressure activity — the header meter, the pressure nudges, and
        // the auto-compaction trigger, which all consume this telemetry — run
        // on the 32k historical literal even for a 1M-window model, compacting
        // long-context runs at a few percent of their real window.
        let context_window_tokens = if usage.context_window_tokens > 0 {
            usage.context_window_tokens
        } else {
            config.agent.loop_config.context_window_tokens
        };
        let context_budget_tokens = (shared::compaction::effective_window_tokens(
            context_window_tokens,
            config.agent.loop_config.fallback_buffer_tokens,
        ) as f32
            * compression_threshold) as usize;
        // The provider-anchored projection when one exists (the same basis the
        // iteration-boundary frames, the pressure nudges, and the run-start
        // auto-compaction trigger read); the raw chars/4 heuristic only backs
        // a session's first turn, before any provider report re-based it. A
        // run-start frame on the raw basis diverged from every later frame on
        // dense transcripts — the meter visibly jumped between the two bases.
        let estimated_prompt_tokens = usage
            .projected_total_tokens
            .unwrap_or(usage.total_estimated_tokens);
        let context_pressure = estimated_prompt_tokens as f32 / context_budget_tokens.max(1) as f32;
        let compressed_history_ratio = if usage.history_messages_total == 0 {
            0.0
        } else {
            usage.history_messages_summarized as f32 / usage.history_messages_total as f32
        };

        Self {
            estimated_prompt_tokens,
            context_budget_tokens,
            context_window_tokens,
            context_pressure,
            compressed_history_ratio,
            protected_recent_messages: usage.history_messages_included,
            summarized_messages: usage.history_messages_summarized,
            tool_schema_count: usage.tool_count,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunState {
    pub run_id: String,
    pub runtime: String,
    pub session_id: SessionId,
    pub channel: String,
    pub user_id: Option<String>,
    pub model: String,
    pub status: RunStatus,
    pub current_iteration: Option<usize>,
    /// The run's spent gate/hold bookkeeping — live hold state an operator
    /// (or the transcript) can inspect while the run executes.
    #[serde(default)]
    pub holds: HoldState,
    /// Whether a compaction landed during THIS run (run-start auto-compaction,
    /// a mid-run pressure/count cut, or the `compact_context` tool). The live
    /// `ContextPressure` activity reads it so the desktop's "compressed
    /// history" toast announces a compaction that actually happened in the
    /// running turn — not every later run on a session that compacted once.
    #[serde(default)]
    pub compacted: bool,
    pub telemetry: OxLoopTelemetry,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub events: Vec<OxLoopEvent>,
    pub steps: Vec<AgentStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_approvals: Vec<AgentCommandApproval>,
}

/// A cheap, broadcast-shaped view of a [`RunState`] for the OxLoop event sink.
///
/// Deep-cloning the entire `RunState` on every OxLoop event (including the
/// growing `events`, `steps`, and `command_approvals` Vecs) just to hand a
/// handful of scalar fields to the broadcast sink is O(n²) in iteration
/// count. `RunSnapshot` carries only the fields any sink reads
/// (`session_id`, `run_id`, `runtime`, `status`, `current_iteration`,
/// `telemetry`), so producing it from `&RunState` is a few `clone()`s of cheap
/// scalars + one `OxLoopTelemetry` (its own fields are scalars/`Option`s), with
/// no Vec copy. The gateway sink builds the same wire payload from it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSnapshot {
    pub run_id: String,
    pub runtime: String,
    pub session_id: SessionId,
    pub status: RunStatus,
    pub current_iteration: Option<usize>,
    pub telemetry: OxLoopTelemetry,
}

impl RunSnapshot {
    /// Build a broadcast snapshot from a live run without copying its history
    /// Vecs. The sink consumes only these fields.
    pub(crate) fn from_run(run: &RunState) -> Self {
        Self {
            run_id: run.run_id.clone(),
            runtime: run.runtime.clone(),
            session_id: run.session_id.clone(),
            status: run.status.clone(),
            current_iteration: run.current_iteration,
            telemetry: run.telemetry.clone(),
        }
    }
}

/// The poll-shaped view of a live [`RunState`] for `GET /oxloop`'s
/// `?detail=false` consumers. The full-history shape clones the run's
/// growing `events` + `steps` Vecs (~600 KB late-run) on every 3 s poll;
/// this carries exactly the fields the desktop's light poll reads —
/// identity + liveness scalars, the newest event timestamp (the run-watch
/// stall clock's reading), and the newest step with an in-flight tool call
/// (the activity strip's server-truth target). The default `detail=true`
/// hydration path keeps the full [`RunState`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveRunLight {
    pub run_id: String,
    pub runtime: String,
    pub session_id: SessionId,
    pub status: RunStatus,
    pub current_iteration: Option<usize>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    /// Newest event timestamp — the stall clock's reading without `events`.
    pub last_event_at: Option<Timestamp>,
    /// The newest step whose tool calls outnumber its results (a call in
    /// flight), if any — the strip's target without `steps`. Boxed so the
    /// light view stays small (the step's buffers live behind one pointer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_step: Option<Box<AgentStep>>,
}

impl ActiveRunLight {
    pub fn from_run(run: &RunState) -> Self {
        let running_step = run
            .steps
            .iter()
            .rev()
            .find(|step| step.tool_calls.len() > step.tool_results.len())
            .cloned()
            .map(Box::new);
        Self {
            run_id: run.run_id.clone(),
            runtime: run.runtime.clone(),
            session_id: run.session_id.clone(),
            status: run.status.clone(),
            current_iteration: run.current_iteration,
            started_at: run.started_at,
            finished_at: run.finished_at,
            last_event_at: run.events.iter().map(|event| event.timestamp).max(),
            running_step,
        }
    }

    /// A liveness-only view synthesized from the supervisor's dispatch
    /// ticket — the fallback for runs the pool's per-agent map cannot see
    /// (that map fills only when the OxLoop starts, and its entry can be
    /// superseded or cleared while the ticket still holds). The `?detail=false`
    /// poll needs identity + liveness; iteration, event stamp, and step
    /// detail stay absent, which the run-watch consumers already tolerate.
    pub fn from_supervisor_ticket(ticket: &shared::supervisor::RunTicket) -> Self {
        Self {
            run_id: ticket.run_id.clone(),
            runtime: OXLOOP_RUNTIME.to_string(),
            session_id: SessionId::from(ticket.session_id.clone().unwrap_or_default()),
            status: RunStatus::Running,
            current_iteration: None,
            started_at: ticket.created_at,
            finished_at: None,
            last_event_at: None,
            running_step: None,
        }
    }
}

pub(crate) struct AgentApprovalBroker {
    pub(crate) memory: Arc<Store>,
    pub(crate) active_runs: Arc<RwLock<HashMap<SessionId, RunState>>>,
    pub(crate) event_sink: Arc<RwLock<Option<OxLoopEventSink>>>,
    /// Per-session cancellation flags. The broker checks the running session's
    /// flag on every poll tick so a cancelled run stops waiting for approval
    /// immediately instead of blocking until
    /// [`shared::types::APPROVAL_TIMEOUT`].
    pub(crate) cancellations: Arc<RwLock<HashMap<SessionId, Arc<AtomicBool>>>>,
    /// The run's supervisor cancellation token (`RunBindings::cancellation`).
    /// The per-session flag above is set by the pool's `cancel_session` (the
    /// `oxloop/cancel` surface), but a run-level cancel (`POST
    /// /runs/:run_id/cancel`) only cancels this token — without observing it
    /// here, a run parked at an approval survives its own cancellation for up
    /// to [`shared::types::APPROVAL_TIMEOUT`] while the supervisor already
    /// reports it cancelled.
    pub(crate) run_cancellation: Option<tokio_util::sync::CancellationToken>,
    /// Activity emitter for forwarding `ApprovalRequested` on the live stream.
    /// The emitter is cloned from the run's emitter when the broker is built
    /// inside `execute_tool`, so it shares the same per-run sequence counter.
    pub(crate) activity: crate::activity::ActivityEmitter,
}

impl std::fmt::Debug for AgentApprovalBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentApprovalBroker")
            .finish_non_exhaustive()
    }
}

/// How often the broker polls the approval row while waiting for a decision.
/// Kept well under [`shared::types::APPROVAL_TIMEOUT`] so the observed latency
/// between a resolution (from any process) and the blocked task resuming is at
/// most one interval. Cheap: a single indexed read per tick.
const APPROVAL_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

// `APPROVAL_TIMEOUT` (the 30-minute ceiling) lives in `shared::types` — the
// gateway REST + CLI surfaces report each pending approval's remaining
// lifetime from the same constant, so the surfaced expiry can never drift
// from the broker's real deadline.

#[async_trait::async_trait]
impl ToolApprovalBroker for AgentApprovalBroker {
    async fn request_command_approval(
        &self,
        approval: AgentCommandApproval,
    ) -> Result<AgentCommandApproval> {
        self.create_approval_row(approval.clone()).await?;
        self.poll_approval(approval).await
    }

    async fn request_command_approvals(
        &self,
        approvals: Vec<AgentCommandApproval>,
    ) -> Result<Vec<AgentCommandApproval>> {
        // Create every pending row + surface every approval card BEFORE any
        // of them blocks on an answer, so an N-question ask renders N floater
        // cards at once instead of one-at-a-time. Each poll then waits independently; the call returns when
        // all N are resolved (or one of them errors).
        for approval in &approvals {
            self.create_approval_row(approval.clone()).await?;
        }
        let mut resolved = Vec::with_capacity(approvals.len());
        for approval in approvals {
            resolved.push(self.poll_approval(approval).await?);
        }
        Ok(resolved)
    }
}

impl AgentApprovalBroker {
    /// Upsert the pending row and surface it (activity + OxLoop event) — the
    /// shared prefix of the single and batch request paths.
    async fn create_approval_row(&self, approval: AgentCommandApproval) -> Result<()> {
        self.memory
            .upsert_agent_command_approval(approval.clone())
            .await?;

        // Forward the request on the live activity stream so the UI can show
        // an inline approval card (parallel to the durable OxLoop event below).
        // `arguments_json` (file writes) lets the floater render the actual
        // content, not just the one-line preview; `reason` carries the full
        // payload (plan body, question + options) for the same reason. Empty
        // reasons stay off the wire so plain command approvals keep their
        // exact prior payload shape.
        self.activity.emit(AgentActivity::ApprovalRequested {
            approval_id: approval.id.clone(),
            tool_call_id: approval.tool_call_id.clone(),
            tool_name: approval.tool_name.clone(),
            preview: approval.command.clone(),
            arguments_json: approval.arguments_json.clone(),
            reason: (!approval.reason.is_empty()).then(|| approval.reason.clone()),
        });

        let event = OxLoopEvent::new(
            "command.approval_requested",
            None,
            format!("{} requested command approval", approval.tool_name),
        )
        .with_payload(serde_json::json!({
            "session_id": approval.session_id,
            "run_id": approval.run_id,
            "approval_id": approval.id,
            "tool_call_id": approval.tool_call_id,
            "tool_name": approval.tool_name,
            "command": approval.command,
            "status": approval.status,
        }));
        let snapshot = {
            let mut active_runs = self.active_runs.write().await;
            active_runs.get_mut(&approval.session_id).map(|run| {
                run.command_approvals.push(approval.clone());
                run.events.push(event.clone());
                RunSnapshot::from_run(run)
            })
        };
        if let Some(snapshot) = snapshot {
            let rowid = self
                .memory
                .record_agent_run_event(event_to_record(
                    &snapshot.run_id,
                    &snapshot.session_id,
                    &event,
                ))
                .await?;
            if let Some(sink) = self.event_sink.read().await.clone() {
                sink(snapshot, event, Some(rowid));
            }
        }
        Ok(())
    }

    /// Block until the row leaves `pending`, the run is cancelled, or the
    /// timeout fires. Polling — instead of awaiting an in-process channel —
    /// means the resolution can come from any process that shares the
    /// database (the CLI, the desktop UI, or another gateway), and a process
    /// restart while an approval is pending cannot strand the row. The
    /// cancellation check on every tick ensures a cancelled run stops waiting
    /// within one poll interval rather than blocking until
    /// [`shared::types::APPROVAL_TIMEOUT`].
    async fn poll_approval(&self, approval: AgentCommandApproval) -> Result<AgentCommandApproval> {
        let deadline = tokio::time::Instant::now() + shared::types::APPROVAL_TIMEOUT;
        loop {
            if tokio::time::Instant::now() >= deadline {
                break Ok(self.timeout_approval(&approval).await);
            }
            // Sleep first, then check: the request just wrote a `pending`
            // row, so there is nothing to observe on the immediate first
            // tick. `timeout_at` bounds the sleep so we never oversleep the
            // deadline.
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::sleep(remaining.min(APPROVAL_POLL_INTERVAL)).await;

            // If the owning run was cancelled while we were sleeping (the
            // pool's per-session flag OR the run's supervisor token), deny the
            // approval immediately so the OxLoop observes the cancellation on
            // its next iteration boundary instead of waiting up to 30 minutes.
            let session_cancelled = self
                .cancellations
                .read()
                .await
                .get(&approval.session_id)
                .map(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
                .unwrap_or(false);
            let run_cancelled = self
                .run_cancellation
                .as_ref()
                .is_some_and(|token| token.is_cancelled());
            if session_cancelled || run_cancelled {
                let mut denied = approval.clone();
                denied.status = AgentCommandApprovalStatus::Denied;
                denied.resolved_at = Some(Utc::now());
                let _ = self
                    .memory
                    .upsert_agent_command_approval(denied.clone())
                    .await;
                return Ok(denied);
            }

            if let Some(row) = self
                .memory
                .read_agent_command_approval(&approval.session_id, &approval.id)
                .await?
            {
                if row.status != AgentCommandApprovalStatus::Pending {
                    // Mirror the resolved row into the in-memory run snapshot
                    // so live views (UI) reflect the decision immediately
                    // without a DB round trip on the next render.
                    if let Some(run) = self.active_runs.write().await.get_mut(&approval.session_id)
                    {
                        if let Some(existing) = run
                            .command_approvals
                            .iter_mut()
                            .find(|item| item.id == row.id)
                        {
                            *existing = row.clone();
                        }
                    }
                    return Ok(row);
                }
            }
        }
    }
}

impl AgentApprovalBroker {
    /// Flip the row to `timed_out` and return the timed-out copy. Best-effort
    /// write: if the store is unavailable the caller still gets the
    /// timed-out value so the tool call can proceed as denied.
    async fn timeout_approval(&self, approval: &AgentCommandApproval) -> AgentCommandApproval {
        let mut timed_out = approval.clone();
        timed_out.status = AgentCommandApprovalStatus::TimedOut;
        timed_out.resolved_at = Some(Utc::now());
        let _ = self
            .memory
            .upsert_agent_command_approval(timed_out.clone())
            .await;
        // The run timeline must agree with the approvals table: a row that
        // flips to timed_out without its resolution event leaves the history
        // showing a pending approval no resolution ever explains. Same
        // best-effort posture as the row flip above.
        let event = OxLoopEvent::new(
            "command.approval_resolved",
            None,
            "Command approval timed out",
        )
        .with_payload(serde_json::json!({
            "session_id": timed_out.session_id,
            "run_id": timed_out.run_id,
            "approval_id": timed_out.id,
            "tool_call_id": timed_out.tool_call_id,
            "tool_name": timed_out.tool_name,
            "command": timed_out.command,
            "approved": false,
            "status": timed_out.status,
            "approved_prefix": Option::<String>::None,
        }));
        let _ = self
            .memory
            .record_agent_run_event(event_to_record(
                &timed_out.run_id,
                &timed_out.session_id,
                &event,
            ))
            .await;
        timed_out
    }
}

pub(crate) fn event_to_record(
    run_id: &str,
    session_id: &SessionId,
    event: &OxLoopEvent,
) -> AgentRunEventRecord {
    AgentRunEventRecord {
        event_id: Uuid::new_v4().to_string(),
        run_id: run_id.to_string(),
        session_id: session_id.clone(),
        name: event.name.clone(),
        iteration: event.iteration,
        message: event.message.clone(),
        payload: event
            .payload
            .clone()
            .unwrap_or_else(|| serde_json::json!({})),
        created_at: event.timestamp,
    }
}

/// The named slices one assembled prompt breaks into.
///
/// Split out of `prepare_prompt` so the same pricing can be re-run against a
/// prompt that is *already on the wire*: a run's context is assembled once at
/// run start and then appended to per iteration, so every surface that quotes
/// a number must price THAT prompt rather than a fresh re-derivation of it
/// (see the context-accounting contract in `docs/runtime-contracts.md`).
#[derive(Debug, Clone)]
pub(crate) struct PromptSlices {
    pub(crate) system_prompt: ContextSectionUsage,
    pub(crate) custom_system_prompt: ContextSectionUsage,
    pub(crate) history_summary: ContextSectionUsage,
    pub(crate) session_brief: ContextSectionUsage,
    pub(crate) workspace_brief: ContextSectionUsage,
    pub(crate) workspace_state: ContextSectionUsage,
    pub(crate) tool_policy: ContextSectionUsage,
    pub(crate) current_user: ContextSectionUsage,
    /// The post-history system tail (volatile session state, workspace state,
    /// the task anchor). Displayed inside `session_brief`/`workspace_state`,
    /// but tracked separately because it sits INSIDE the trailing message run:
    /// a live re-price subtracts it to find the conversation.
    pub(crate) tails: ContextSectionUsage,
}

/// The conversation slice of a live prompt — the compiled history plus every
/// per-iteration append.
pub(crate) struct LiveHistory {
    pub(crate) usage: ContextSectionUsage,
    pub(crate) reasoning: ContextSectionUsage,
}

/// Measure the conversation slice of a prompt whose pre-history block and
/// post-history tail are already known.
///
/// A run appends to its prompt instead of re-assembling it, so the history
/// region is "everything after the leading system block, minus the tail and
/// the current user message" — the two regions that sit inside that trailing
/// span but belong to other slices. Reasoning is reported as its own
/// sub-slice, the way `compile_history` splits it for the run-start assembly.
pub(crate) fn live_history_usage(messages: &[ChatMessage], slices: &PromptSlices) -> LiveHistory {
    // The leading contiguous run of system-role messages is the pre-history
    // block (base prompt, guardrails, autonomy line, briefs, tool
    // policy) — the same boundary `PrefixFingerprint` keys the opening on.
    let opening_len = messages
        .iter()
        .position(|m| m.role != "system")
        .unwrap_or(messages.len());
    let span = messages[opening_len..].to_vec();
    let span = crate::context::usage_for_messages(&span);
    let usage = ContextSectionUsage {
        serialized_chars: span
            .serialized_chars
            .saturating_sub(slices.history_summary.serialized_chars)
            .saturating_sub(slices.tails.serialized_chars)
            .saturating_sub(slices.current_user.serialized_chars),
        estimated_tokens: span
            .estimated_tokens
            .saturating_sub(slices.history_summary.estimated_tokens)
            .saturating_sub(slices.tails.estimated_tokens)
            .saturating_sub(slices.current_user.estimated_tokens),
        message_count: span
            .message_count
            .saturating_sub(slices.history_summary.message_count)
            .saturating_sub(slices.tails.message_count)
            .saturating_sub(slices.current_user.message_count),
    };
    let reasoning_chars = messages[opening_len..]
        .iter()
        .filter_map(|message| message.reasoning_content.as_deref())
        .map(str::len)
        .sum::<usize>();
    LiveHistory {
        usage,
        reasoning: ContextSectionUsage {
            serialized_chars: reasoning_chars,
            estimated_tokens: reasoning_chars.div_ceil(4),
            message_count: messages[opening_len..]
                .iter()
                .filter(|message| message.reasoning_content.is_some())
                .count(),
        },
    }
}

/// Everything `Agent::price_prompt` needs to turn an assembled prompt into the
/// report the meter, the popover, and the usage anchor all read.
pub(crate) struct PromptPriceInputs<'a> {
    pub(crate) session_id: &'a SessionId,
    pub(crate) slices: PromptSlices,
    /// The compiled history slice's own usage and its reasoning sub-slice.
    pub(crate) history: ContextSectionUsage,
    pub(crate) reasoning: ContextSectionUsage,
    pub(crate) tool_messages_included: usize,
    pub(crate) tool_messages_truncated: usize,
    pub(crate) retained_window: ContextSectionUsage,
    pub(crate) total_history_messages: usize,
    /// The assembled prompt, priced as a whole for the projection input.
    pub(crate) llm_messages: &'a [ChatMessage],
    pub(crate) tool_schemas: &'a [ToolSchema],
    /// The resolved compression threshold for this run — session override >
    /// config default, resolved once by the caller (`SessionOverrides`) so the
    /// pricing and the triggers share one value.
    pub(crate) compression_threshold: f32,
    pub(crate) compact_mode: bool,
    pub(crate) max_history_window: usize,
    pub(crate) inline_images_attached: bool,
    pub(crate) checkpoint_id: Option<String>,
    pub(crate) checkpoint_details: shared::types::ContextCheckpointDetails,
    pub(crate) brief_sections: Vec<BriefSectionUsage>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedPrompt {
    pub(crate) llm_messages: Vec<ChatMessage>,
    pub(crate) tool_schemas: Vec<ToolSchema>,
    /// The `required_for_workspace_tasks` contract's run-start read: true when
    /// this send classifies as a workspace action, so the tool-use contract
    /// line rides the prompt and a prose-only first response can be held once.
    /// Purely advisory — the wire `tool_choice` stays Auto unconditionally.
    pub(crate) workspace_action_expected: bool,
    pub(crate) usage: ContextUsageReport,
    /// The named slices this prompt broke into. Kept on the prompt so a run's
    /// live re-price measures the conversation against the same slices the
    /// run-start assembly used — the meter and the wire prompt share one basis.
    pub(crate) slices: PromptSlices,
    /// The stable workspace-brief half as THIS run serves it. Threaded back
    /// into mid-run prompt rebuilds (`rebuild_prompt_after_compaction`) so an
    /// overflow/compaction retry reproduces the run-start pre-history
    /// byte-for-byte instead of re-reading files the model may have edited
    /// since. Empty when there was no stable brief.
    pub(crate) stable_workspace_brief: String,
    /// Absolute paths of the instruction files the run-start brief injected
    /// — the runner's on-demand nested-instruction dedup seed (agents.md
    /// "closest file wins": files already in the prompt are never re-injected
    /// when the model touches their subtree).
    pub(crate) injected_instruction_paths: Vec<PathBuf>,
    /// True when the context build behind this prompt compacted history (the
    /// run-start inline cut). `prepare_prompt` runs before the run's RunState
    /// exists, so the runner lifts this onto the run record once the run
    /// begins — the live pressure frames read the run record's flag.
    pub(crate) compacted: bool,
    /// True when this run is a pure-vision turn (the cell's benchmark task
    /// persisted `allow_tools_on_image_turns = 0` and an image is attached):
    /// the wire carries no tools and the prompt's tool index renders the
    /// vision-only notice. The runner persists `oxloop.tools.vision_only` from
    /// it, so a tool-less image turn is one event-log query instead of an
    /// archaeology dig through the transcript.
    pub(crate) vision_only: bool,
}

pub(crate) struct PromptRunRequest<'a> {
    pub(crate) session_id: &'a SessionId,
    pub(crate) user_message: &'a str,
    pub(crate) channel: &'a str,
    pub(crate) user_id: Option<&'a str>,
    pub(crate) route_context: Option<AgentRouteContext>,
    pub(crate) bindings: Option<RunBindings>,
}

pub(crate) struct PromptBuildRequest<'a> {
    pub(crate) session_id: &'a SessionId,
    pub(crate) prompt_message: &'a str,
    pub(crate) routing_text: &'a str,
    pub(crate) inline_images_attached: bool,
    /// Run-start stable workspace brief, served verbatim instead of re-reading
    /// the disk on a mid-run prompt rebuild (overflow recovery, `compact_context`
    /// — the two rebuilds inside a live run). The model edited the workspace to
    /// get here; re-reading instruction files / project memory now would shift
    /// the rebuilt prefix beyond the unavoidable summary change and re-bill the
    /// entire cached prefix at the miss rate. `None` on every fresh run start —
    /// those SHOULD pick up on-disk changes (that is the refresh point).
    pub(crate) frozen_stable_workspace_brief: Option<String>,
    /// Whether this run is goal-driven (`channel == shared::goal::GOAL_CHANNEL`).
    /// Goal runs are autonomous: plan mode and the blocking `question` ask are
    /// held out of the surface, the plan gate never arms, and the tool index
    /// never advertises them. Derived from the run channel at every
    /// construction site so fresh runs and mid-run rebuilds agree.
    pub(crate) goal_run: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledHistory {
    pub(crate) llm_messages: Vec<ChatMessage>,
    pub(crate) usage: ContextSectionUsage,
    /// The reasoning/chain-of-thought portion of `usage` — a sub-component of
    /// recent history, surfaced separately so the context breakdown can show
    /// reasoning as its own slice. The frontend subtracts this from
    /// `recent_history` so the donut slices stay additive and sum to the total.
    pub(crate) reasoning_usage: ContextSectionUsage,
    pub(crate) tool_messages_included: usize,
    pub(crate) tool_messages_truncated: usize,
}

/// Per-session overrides for the agent-generation settings that are read inside
/// **sync** prompt-build helpers (`build_system_prompt`, `compile_history`) —
/// those helpers can't read session metadata themselves (no `session_id`, not
/// async), so the override is resolved once at the async call site and the
/// resolved values are threaded in here. Each field is the *effective* value
/// (override if set, else the agent config default) — the cascade
/// (session → provider config → built-in default) is resolved before this struct
/// is built, so consumers read a plain `bool`/`usize` with no fallback logic.
#[derive(Debug, Clone)]
pub(crate) struct SessionOverrides {
    pub compact_mode: bool,
    pub send_reasoning_in_history: bool,
    /// Reasoning-replay cap (the LAST N assistant turns re-send their
    /// reasoning). `None` = unlimited. Resolved as the session override, else
    /// the goal lever for goal-channel runs, else the agent config.
    pub reasoning_replay_window: Option<usize>,
    /// Auto-compaction level: the fraction of the effective window the
    /// projected prompt may reach before compaction fires. Resolved as the
    /// session override, else `[agent.loop] compression_threshold`. This is
    /// the single effective value the pressure trigger, the D1 clearance, and
    /// the meter all read — none of them re-reads the config.
    pub compression_threshold: f32,
    pub max_history_window: usize,
    pub max_tool_output_chars: usize,
    /// Per-session system-prompt override (`oxagent.system_prompt`): a full
    /// replacement for the selected agent's system
    /// prompt, read live by the runner on the next turn. `None` falls back to
    /// the agent's resolved prompt. Owned (not `&str`) because the resolver
    /// reads it from freshly-fetched metadata.
    pub system_prompt: Option<String>,
    /// Per-session plan-mode override (`oxagent.plan_mode`). When `true`, the run
    /// uses a read-only tool surface and the first no-tool-call final answer is
    /// gated behind an approval request (the proposed plan). The plan-approval
    /// gate clears this back to `false` on approval so the post-approval run
    /// sees the full tool surface. See `runner.rs` (the final-answer branch).
    pub plan_mode: bool,
    /// Resolved loop posture (session override `oxagent.loop_posture` →
    /// `[agent.loop] posture` → built-in default): the tier map's input —
    /// a gate may only fire when the posture intervenes at least as much
    /// as the gate's registry tier requires.
    pub loop_posture: config::Posture,
    /// The applied compile-time prune cap (D1 prune-before-compact,
    /// session key `oxagent.compaction_pruned`): compiled tool rows render
    /// at `min(wire cap, this)` once a pruned view cleared the compaction
    /// budget without a summary. `None` = no prune applied.
    pub compaction_pruned_cap: Option<usize>,
    /// Per-session swarm-tools override (`oxagent.swarm_tools`). When `false`
    /// (the default), the delegation family (`swarm_spawn`/`swarm_apply`/
    /// `grug_agent`) is held out of the wire `tools` array, the system-prompt
    /// tool index, and dispatch — a normal chat's cached prefix never carries
    /// the swarm schemas, and a hallucinated call is rejected as undeclared.
    /// `true` (stamped by the swarm launch or set via PATCH) admits it.
    /// Scoped child runs (benchmark/consult/swarm children) build explicit
    /// catalog allowlists and never read this.
    pub swarm_tools: bool,
    /// The session's Subagents surface state (`oxagent.grug_roster.surface`,
    /// the composer pill): `On` admits the delegation family every turn;
    /// `Auto` (the default) and `Off` both leave it off the wire. The launch
    /// stamp (`swarm_tools`) outranks both; see `swarm_gate_admits`.
    pub grug_surface: GrugSurface,
    /// Admitted domain-tool names for the session — the resolved
    /// `oxagent.domain_tools` set with keyword classification folded in by the
    /// run-start resolver. Domain tools absent from this set are held out of
    /// the wire `tools` array, the tool index, and dispatch; a keyword match
    /// on the send or an operator stamp is what brings one in. With
    /// `[agent.loop] domain_tools_on_demand = false` the resolver admits the
    /// whole table, restoring the everything-registered surface.
    pub domain_admissions: HashSet<String>,
    /// Run-scoped autonomy flag (NOT session metadata): set by the entrypoint
    /// when the run's channel is `shared::goal::GOAL_CHANNEL`. A goal run is
    /// autonomous — plan mode never arms and the blocking `question`/`enter_plan_mode`
    /// tools stay off the surface, the tool index, and the prompt. Defaults to
    /// `false` at resolution; the run channel flips it before any builder runs.
    pub goal_autonomous: bool,
    /// Run-scoped pure-vision flag (NOT session metadata): true when this turn
    /// carries an inline image and the cell's benchmark task persisted
    /// `allow_tools_on_image_turns = 0` (SQLite `benchmark_tasks`; chats always
    /// keep the surface). The wire surface, this tool index, and dispatch all
    /// read it, so a hidden tool is hidden everywhere — an index that
    /// advertises a tool the wire dropped is what turned a vision-only turn
    /// into a run whose every call was rejected.
    pub image_turn_vision_only: bool,
    /// Whether this session's workspace is a git repository — the repo-index
    /// family's conditioning input. Resolved once at run start (one `stat` of
    /// `<workspace>/.git`) so the wire surface, the tool index, and dispatch
    /// all agree; a non-repo session sees no repo-index schema at all.
    pub git_workspace: bool,
    /// The delegation roster's profile ids, threaded from the run's swarm
    /// binding when the delegation family is admitted on this run's wire
    /// (the pill's On, a launch stamp, or a full domain table). Empty on
    /// every other run: the armed-roster system-prompt line and the
    /// delegation nudge both key off it, so an unarmed session pays nothing.
    pub delegation_roster: Vec<String>,
    /// The wave's per-wave seat budget (one `swarm_spawn` wave's cap),
    /// resolved from the session roster's `worker_count` / `[swarm]
    /// default_workers` and refined from the bound orchestrator. Stated in
    /// the armed-roster prompt line so the planner sizes its first wave
    /// against the real cap instead of learning it from a rejected call.
    pub delegation_worker_slots: usize,
}

impl SessionOverrides {
    /// Effective values with no session override — straight from the agent
    /// config. Used by the non-session-scoped paths (tests, preview) where there
    /// is no session metadata to read.
    #[cfg(test)]
    pub(crate) fn from_config(config: &config::Config) -> Self {
        Self {
            system_prompt: None,
            loop_posture: config.agent.loop_config.posture,
            compaction_pruned_cap: None,
            compression_threshold: config.agent.loop_config.compression_threshold,
            compact_mode: config.agent.compact_mode,
            send_reasoning_in_history: config.agent.send_reasoning_in_history,
            reasoning_replay_window: config.agent.reasoning_replay_window,
            max_history_window: config.agent.max_history_window,
            max_tool_output_chars: config.agent.max_tool_output_chars,
            plan_mode: false,
            swarm_tools: false,
            grug_surface: GrugSurface::Auto,
            domain_admissions: domain_admissions_for_config(config),
            goal_autonomous: false,
            image_turn_vision_only: false,
            // Non-repo is the safe default for the cfg(test) resolver: a
            // session-less path has no workspace to inspect, and the family
            // simply stays off its surface.
            git_workspace: false,
            delegation_roster: Vec::new(),
            delegation_worker_slots: config.swarm.default_workers as usize,
        }
    }
}

/// The domain-admission set implied by config alone (no session metadata): the
/// whole domain table when the gate is off, nothing when it is on.
pub(crate) fn domain_admissions_for_config(config: &config::Config) -> HashSet<String> {
    if config.agent.loop_config.domain_tools_on_demand {
        HashSet::new()
    } else {
        shared::types::all_domain_tool_names().into_iter().collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrajectoryStep {
    pub iteration: usize,
    pub llm_content: String,
    pub finish_reason: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_results: Vec<ToolResult>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub llm_reasoning: Option<String>,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    pub reasoning_tokens: Option<u64>,
    pub reasoning_tokens_estimate: Option<u64>,
    pub usage_source: String,
    pub provider_attempts: Option<usize>,
    pub raw_usage: Option<serde_json::Value>,
    /// Stream phase windows from [`crate::turn_source::TurnStreamTiming`],
    /// flattened (streaming path only; `None` on whole-turn responses).
    /// Durable per-step columns in `agent_run_steps`; rates are derived by
    /// readers, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_open_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_decode_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_decode_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_decode_ms: Option<u64>,
    /// Each tool call's own dispatch window, in call order. Audit-side only:
    /// the durable receipt stamps its per-call rows from these, so a call's
    /// cost is never read off the iteration window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_timings: Vec<shared::types::ToolCallTiming>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrajectoryRecord {
    pub run_id: String,
    pub session_id: SessionId,
    pub channel: String,
    pub user_id: Option<String>,
    pub user_message: String,
    pub model: String,
    pub route_context: Option<AgentRouteContext>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub status: String,
    pub final_response: Option<String>,
    pub final_reasoning: Option<String>,
    pub error: Option<String>,
    pub steps: Vec<TrajectoryStep>,
    /// Last durable `oxloop.context.pressure` level (0 green / 1 amber /
    /// 2 red) — the transition gate, so only level crossings persist.
    #[serde(default)]
    pub last_pressure_level: Option<u8>,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    pub reported_reasoning_tokens: u64,
    pub reasoning_tokens_complete: bool,
    pub estimated_reasoning_tokens: u64,
    pub usage_source: String,
    pub provider_attempts: Option<usize>,
    pub provider_retry_count: Option<usize>,
    pub provider_attempts_complete: bool,
    /// Sum of provider-reported cached-prefix (cache-hit) input tokens across
    /// all LLM iterations — automatic prefix caching (DeepSeek's
    /// `prompt_cache_hit_tokens`, OpenRouter/GLM's nested `cached_tokens`).
    /// Zero when the provider reports no breakdown.
    pub cached_input_tokens: u64,
    /// Sum of provider-reported cache-write tokens across all iterations.
    pub cache_write_tokens: u64,
    /// Sum of provider-reported full-price (cache-miss) input tokens across
    /// all iterations — only from calls where the provider reported a cache
    /// breakdown, so it never estimates. Zero when no call reported one.
    pub cache_miss_tokens: u64,
    /// Number of LLM iterations whose usage carried any provider-reported
    /// cache breakdown (read, write, or miss). The coverage signal that
    /// keeps "provider doesn't report breakdowns" distinguishable from a
    /// measured 0% hit rate in the durable aggregates.
    pub cache_breakdown_calls: u64,
    /// The run's effective outbound thinking style (resolved from the
    /// provider at run start — pin, host, or model detection) and level
    /// (profile/connection default shadowed by the session override). `None`
    /// level = nothing emitted; `None` style = unrecognized endpoint. The
    /// durable audit trail for "what did this run's thinking knob ship?".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// The run's first prompt build, per injected section: the
    /// durable line items the run row persists. Stamped once at the first
    /// build — the prefix-stable contract makes that build the run's shape.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) prompt_section_sizes: Vec<BriefSectionUsage>,
    /// Serialized byte size of the run's start-of-run tool surface (the wire
    /// `tools` array). `None` until the first build stamps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tool_surface_bytes: Option<usize>,
    #[serde(skip)]
    usage_observations: usize,
}

/// Estimate tokens for provider-emitted reasoning text using the same
/// conservative chars/4 convention used by context-pressure accounting.
/// This is a visible-text estimate only; it cannot reveal hidden reasoning.
pub(crate) fn estimate_visible_reasoning_tokens(text: Option<&str>) -> Option<u64> {
    let chars = text?.chars().count();
    (chars > 0).then(|| chars.div_ceil(4) as u64)
}

impl TrajectoryRecord {
    pub fn new(
        session_id: SessionId,
        channel: &str,
        user_id: Option<&str>,
        user_message: &str,
        model: &str,
        route_context: Option<AgentRouteContext>,
    ) -> Self {
        Self {
            run_id: Uuid::new_v4().to_string(),
            last_pressure_level: None,
            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
            session_id,
            channel: channel.to_string(),
            user_id: user_id.map(ToString::to_string),
            user_message: user_message.to_string(),
            model: model.to_string(),
            route_context,
            started_at: Utc::now(),
            finished_at: None,
            status: "running".to_string(),
            final_response: None,
            final_reasoning: None,
            error: None,
            steps: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: Some(0),
            provider_retry_count: Some(0),
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            thinking_style: None,
            reasoning_effort: None,
            usage_observations: 0,
        }
    }

    /// Accumulate token usage from a single LLM response into the run totals.
    pub(crate) fn add_usage(
        &mut self,
        usage: &llm_providers::TokenUsage,
        reasoning_content: Option<&str>,
    ) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(usage.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(usage.completion_tokens);
        self.total_tokens = self.total_tokens.saturating_add(usage.total_tokens);
        if let Some(reasoning_tokens) = usage.reasoning_tokens {
            self.reported_reasoning_tokens = self
                .reported_reasoning_tokens
                .saturating_add(reasoning_tokens);
        } else {
            self.reasoning_tokens_complete = false;
        }
        self.estimated_reasoning_tokens = self
            .estimated_reasoning_tokens
            .saturating_add(estimate_visible_reasoning_tokens(reasoning_content).unwrap_or(0));
        // Automatic prefix caching (DeepSeek/OpenRouter/GLM): accumulate the
        // provider-reported cache-hit and cache-write tokens so the run row
        // carries a durable cache-hit total (and with it a hit rate).
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(usage.cached_input_tokens.unwrap_or(0));
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(usage.cache_write_tokens.unwrap_or(0));
        if usage.cache_breakdown_reported() {
            self.cache_breakdown_calls = self.cache_breakdown_calls.saturating_add(1);
            self.cache_miss_tokens = self
                .cache_miss_tokens
                .saturating_add(usage.cache_miss_tokens.unwrap_or(0));
        }
        if self.usage_observations == 0 {
            self.usage_source = usage.total_tokens_source.as_str().to_string();
        } else if self.usage_source != usage.total_tokens_source.as_str() {
            self.usage_source = "mixed".to_string();
        }
        self.usage_observations = self.usage_observations.saturating_add(1);
        if self.provider_attempts_complete {
            match usage.provider_attempts {
                Some(attempts) => {
                    let current = self.provider_attempts.unwrap_or(0);
                    self.provider_attempts = Some(current.saturating_add(attempts));
                    let current_retries = self.provider_retry_count.unwrap_or(0);
                    self.provider_retry_count =
                        Some(current_retries.saturating_add(attempts.saturating_sub(1)));
                }
                None => {
                    self.provider_attempts_complete = false;
                    self.provider_attempts = None;
                    self.provider_retry_count = None;
                }
            }
        }
    }

    pub(crate) fn to_agent_run_record(&self) -> AgentRunRecord {
        let usage_observed = self.usage_observations > 0;
        let reasoning_tokens_complete = usage_observed && self.reasoning_tokens_complete;
        // A ladder-death run can carry attempts (the provider-attempts
        // marker parsed at the terminal llm-error site) with zero usage
        // observations — the marker is authoritative on its own. A fresh
        // trajectory's initialized `Some(0)` stays incomplete (unknown),
        // exactly as before; a real ladder always reports ≥ 1 attempt.
        let provider_attempts_complete = (usage_observed && self.provider_attempts_complete)
            || self.provider_attempts.is_some_and(|attempts| attempts > 0);
        AgentRunRecord {
            // Stamped by `persist_agent_run_audit` from the session's newest
            // answer row.
            final_message_id: None,
            // Stamped by `persist_agent_run_audit` after the snapshot upsert.
            harness_snapshot_id: None,
            prompt_section_sizes: self
                .prompt_section_sizes
                .iter()
                .map(|section| memory::RunSectionSize {
                    name: section.name.clone(),
                    serialized_chars: section.serialized_chars,
                    estimated_tokens: section.estimated_tokens,
                    cache_hint: section.cache_hint.clone(),
                })
                .collect(),
            tool_surface_bytes: self.tool_surface_bytes,
            run_id: self.run_id.clone(),
            session_id: self.session_id.clone(),
            channel: self.channel.clone(),
            user_id: self.user_id.clone(),
            model: self.model.clone(),
            thread_id: self
                .route_context
                .as_ref()
                .map(|context| context.thread_id.clone())
                .unwrap_or_else(|| self.session_id.clone()),
            route_mode: self
                .route_context
                .as_ref()
                .map(|context| context.route_mode.clone()),
            requested_agent: self
                .route_context
                .as_ref()
                .and_then(|context| context.requested_agent.clone()),
            selected_agent: self
                .route_context
                .as_ref()
                .map(|context| context.selected_agent.clone()),
            status: self.status.clone(),
            started_at: self.started_at,
            finished_at: self.finished_at,
            final_response: self.final_response.clone(),
            final_reasoning: self.final_reasoning.clone(),
            error: self.error.clone(),
            total_tool_calls: self.steps.iter().map(|step| step.tool_calls.len()).sum(),
            steps: self
                .steps
                .iter()
                .map(|step| AgentRunStepRecord {
                    iteration: step.iteration,
                    llm_content: step.llm_content.clone(),
                    finish_reason: step.finish_reason.clone(),
                    tool_calls: step.tool_calls.clone(),
                    tool_results: step.tool_results.clone(),
                    started_at: step.started_at,
                    finished_at: step.finished_at,
                    llm_reasoning: step.llm_reasoning.clone(),
                    prompt_tokens: step.prompt_tokens,
                    completion_tokens: step.completion_tokens,
                    total_tokens: step.total_tokens,
                    reasoning_tokens: step.reasoning_tokens,
                    reasoning_tokens_estimate: step.reasoning_tokens_estimate,
                    usage_source: step.usage_source.clone(),
                    provider_attempts: step.provider_attempts,
                    stream_open_ms: step.stream_open_ms,
                    first_token_ms: step.first_token_ms,
                    stream_decode_ms: step.stream_decode_ms,
                    reasoning_decode_ms: step.reasoning_decode_ms,
                    content_decode_ms: step.content_decode_ms,
                })
                .collect(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            total_tokens: self.total_tokens,
            reported_reasoning_tokens: self.reported_reasoning_tokens,
            reasoning_tokens_complete,
            estimated_reasoning_tokens: self.estimated_reasoning_tokens,
            usage_source: self.usage_source.clone(),
            provider_attempts: provider_attempts_complete
                .then_some(self.provider_attempts)
                .flatten(),
            provider_retry_count: provider_attempts_complete
                .then_some(self.provider_retry_count)
                .flatten(),
            provider_attempts_complete,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_tokens: self.cache_write_tokens,
            cache_miss_tokens: self.cache_miss_tokens,
            cache_breakdown_calls: self.cache_breakdown_calls,
            thinking_style: self.thinking_style.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
        }
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    /// `RunSnapshot::from_run` must carry exactly the broadcast fields the sink
    /// reads (`session_id`, `run_id`, `runtime`, `status`, `current_iteration`,
    /// `telemetry`) and must NOT clone the growing history Vecs (`events`,
    /// `steps`, `command_approvals`). This is the O(n²) clone the snapshot was
    /// introduced to eliminate — the test asserts the snapshot is cheap by
    /// confirming those Vecs don't appear on it at all (compile-time property)
    /// and that the scalar fields copy through correctly.
    #[test]
    fn run_snapshot_carries_only_broadcast_fields() {
        let now = chrono::Utc::now();
        let run = RunState {
            run_id: "run-1".to_string(),
            runtime: OXLOOP_RUNTIME.to_string(),
            session_id: "sess-1".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "test".to_string(),
            status: RunStatus::Running,
            current_iteration: Some(3),
            holds: HoldState::default(),
            compacted: false,
            telemetry: OxLoopTelemetry {
                estimated_prompt_tokens: 1000,
                context_budget_tokens: 25_600,
                context_window_tokens: 32_000,
                context_pressure: 0.25,
                compressed_history_ratio: 0.2,
                protected_recent_messages: 8,
                summarized_messages: 2,
                tool_schema_count: 4,
            },
            started_at: now,
            finished_at: None,
            // Pad the history Vecs so a deep clone would be measurably larger
            // than the snapshot. The snapshot must not copy these.
            events: (0..50)
                .map(|i| OxLoopEvent::new("iteration.started", Some(i), "started"))
                .collect(),
            steps: (0..50)
                .map(|i| AgentStep {
                    iteration: i,
                    llm_content: "x".repeat(1024),
                    finish_reason: Some("stop".to_string()),
                    tool_calls: Vec::new(),
                    tool_results: Vec::new(),
                    started_at: now,
                    finished_at: Some(now),
                    llm_reasoning: None,
                })
                .collect(),
            command_approvals: Vec::new(),
        };
        let snapshot = RunSnapshot::from_run(&run);
        assert_eq!(snapshot.run_id, "run-1");
        assert_eq!(snapshot.runtime, OXLOOP_RUNTIME);
        assert_eq!(snapshot.session_id, "sess-1");
        assert_eq!(snapshot.status, RunStatus::Running);
        assert_eq!(snapshot.current_iteration, Some(3));
        assert_eq!(snapshot.telemetry.estimated_prompt_tokens, 1000);
        assert_eq!(snapshot.telemetry.tool_schema_count, 4);
    }
}

#[cfg(test)]
mod trajectory_usage_tests {
    use super::*;
    use llm_providers::{TokenCountSource, TokenUsage};

    #[test]
    fn trajectory_usage_preserves_provenance_and_retry_arithmetic() {
        let mut trajectory = TrajectoryRecord::new(
            "session".to_string(),
            "chat",
            None,
            "question",
            "deepseek-r1",
            None,
        );
        trajectory.add_usage(
            &TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 20,
                total_tokens: 30,
                reasoning_tokens: Some(8),
                total_tokens_source: TokenCountSource::ProviderReported,
                cached_input_tokens: None,
                cache_write_tokens: None,
                cache_miss_tokens: None,
                raw_usage: Some(serde_json::json!({"total_tokens": 30})),
                provider_attempts: Some(2),
            },
            Some("12345678"),
        );
        trajectory.add_usage(
            &TokenUsage {
                prompt_tokens: 5,
                completion_tokens: 6,
                total_tokens: 11,
                reasoning_tokens: None,
                total_tokens_source: TokenCountSource::ProviderComponents,
                cached_input_tokens: None,
                cache_write_tokens: None,
                cache_miss_tokens: None,
                raw_usage: None,
                provider_attempts: Some(1),
            },
            Some("1234"),
        );

        assert_eq!(trajectory.prompt_tokens, 15);
        assert_eq!(trajectory.completion_tokens, 26);
        assert_eq!(trajectory.total_tokens, 41);
        assert_eq!(trajectory.reported_reasoning_tokens, 8);
        assert!(!trajectory.reasoning_tokens_complete);
        assert_eq!(trajectory.estimated_reasoning_tokens, 3);
        assert_eq!(trajectory.usage_source, "mixed");
        assert_eq!(trajectory.provider_attempts, Some(3));
        assert_eq!(trajectory.provider_retry_count, Some(1));
        assert!(trajectory.provider_attempts_complete);
    }

    #[test]
    fn trajectory_without_provider_usage_remains_unknown() {
        let trajectory = TrajectoryRecord::new(
            "session".to_string(),
            "chat",
            None,
            "question",
            "deepseek-r1",
            None,
        );

        let record = trajectory.to_agent_run_record();

        assert_eq!(record.usage_source, "unknown");
        assert!(!record.reasoning_tokens_complete);
        assert_eq!(record.provider_attempts, None);
        assert_eq!(record.provider_retry_count, None);
        assert!(!record.provider_attempts_complete);
    }
}

#[cfg(test)]
mod budget_tests {
    use super::IterationBudget;

    #[test]
    fn next_increments_and_caps_at_max() {
        let mut b = IterationBudget::new(3);
        assert_eq!(b.next(), Some(0));
        assert_eq!(b.next(), Some(1));
        assert_eq!(b.next(), Some(2));
        // Budget exhausted.
        assert_eq!(b.next(), None);
        assert_eq!(b.next(), None);
    }

    #[test]
    fn refund_returns_a_consumed_turn() {
        // The load-bearing property for the malformed-tool-arg retry fix: a
        // refunded turn must be reusable, so a model that retries a parse error
        // doesn't lose budget for actual work.
        let mut b = IterationBudget::new(2);
        assert_eq!(b.next(), Some(0)); // consume turn 0
        b.refund(); // give it back
        assert_eq!(b.next(), Some(0)); // turn 0 is available again
        assert_eq!(b.next(), Some(1)); // turn 1
        assert_eq!(b.next(), None); // exhausted at the original max
    }

    #[test]
    fn refund_is_a_noop_when_nothing_consumed() {
        let mut b = IterationBudget::new(2);
        b.refund(); // used_turns is 0 — must not underflow
        assert_eq!(b.next(), Some(0));
        assert_eq!(b.next(), Some(1));
        assert_eq!(b.next(), None);
    }

    #[test]
    fn repeated_refunds_cant_exceed_consumed() {
        // A model can't game the refund into infinite turns: refunding more
        // than was consumed saturates at 0 (never negative).
        let mut b = IterationBudget::new(2);
        b.next();
        b.refund();
        b.refund();
        b.refund();
        assert_eq!(b.next(), Some(0));
        assert_eq!(b.next(), Some(1));
        assert_eq!(b.next(), None);
    }

    #[test]
    fn restart_grants_fresh_allowance_without_reissuing_iterations() {
        // The load-bearing property for the plan-approval resume: the run gets
        // a fresh max_turns of allowance, but the iteration index stays
        // monotonic — agent_run_steps is UNIQUE on (run_id, iteration), and a
        // from-zero reset made the post-approval steps collide with the stored
        // pre-approval ones inside record_agent_run's terminal transaction,
        // losing the run-row finalization entirely.
        let mut b = IterationBudget::new(3);
        assert_eq!(b.next(), Some(0));
        assert_eq!(b.next(), Some(1));
        assert_eq!(b.next(), Some(2));
        assert_eq!(b.next(), None);
        b.restart();
        // Fresh allowance of 3 — but continuing at index 3, not 0.
        assert_eq!(b.next(), Some(3));
        assert_eq!(b.next(), Some(4));
        assert_eq!(b.next(), Some(5));
        assert_eq!(b.next(), None);
    }

    #[test]
    fn restart_from_an_unexhausted_budget_extends_from_the_current_index() {
        // The approval can land before the investigation budget runs out; the
        // execution allowance is still a full max_turns from wherever the run
        // stands.
        let mut b = IterationBudget::new(5);
        assert_eq!(b.next(), Some(0));
        b.restart();
        assert_eq!(b.next(), Some(1));
        assert_eq!(b.next(), Some(2));
        assert_eq!(b.next(), Some(3));
        assert_eq!(b.next(), Some(4));
        assert_eq!(b.next(), Some(5));
        assert_eq!(b.next(), None);
    }

    #[test]
    fn a_zero_ceiling_never_exhausts_and_survives_a_restart() {
        // `max_iterations = 0` is the operator's explicit opt-out of the turn
        // COUNT (the wall-clock watchdog and the stall guards still bound the
        // run). Before this, a zero budget meant "no turns at all" and every
        // constructor clamped it to 1 — a silent one-turn run wearing the sign
        // of "no limit" instead of the thing itself.
        let mut b = IterationBudget::new(0);
        assert!(!b.has_turn_cap());
        for index in 0..2_000 {
            assert_eq!(b.next(), Some(index));
        }
        // The plan-mode approval gate re-grants mid-run; an uncapped run must
        // stay uncapped across it rather than collapsing to the current index.
        b.restart();
        assert_eq!(b.next(), Some(2_000));
        assert!(!b.has_turn_cap());
    }

    #[test]
    fn a_capped_budget_still_reports_its_cap() {
        let b = IterationBudget::new(3);
        assert!(b.has_turn_cap());
        assert_eq!(b.max_turns(), 3);
    }
}

#[cfg(test)]
mod broker_tests {
    use super::*;
    use crate::activity::ActivityEmitter;
    use shared::types::{AgentCommandApproval, AgentCommandApprovalStatus};

    async fn broker_memory(dir: &tempfile::TempDir) -> Arc<Store> {
        Arc::new(Store::from(
            memory::Memory::load_persistent(dir.path().join("broker.db"))
                .await
                .unwrap(),
        ))
    }

    #[tokio::test]
    async fn batch_creates_all_rows_before_polling_any() {
        let dir = tempfile::tempdir().unwrap();
        let memory = broker_memory(&dir).await;
        let broker = AgentApprovalBroker {
            memory: Arc::clone(&memory),
            active_runs: Arc::new(RwLock::new(HashMap::new())),
            event_sink: Arc::new(RwLock::new(None)),
            cancellations: Arc::new(RwLock::new(HashMap::new())),
            run_cancellation: None,
            activity: ActivityEmitter::none(),
        };
        let approvals: Vec<AgentCommandApproval> = (0..3)
            .map(|i| {
                AgentCommandApproval::pending(
                    "sess-batch",
                    "run-1",
                    format!("call-{i}"),
                    "question",
                    format!("Q{i}"),
                    format!("Q{i}"),
                )
            })
            .collect();
        let ids: Vec<String> = approvals.iter().map(|a| a.id.clone()).collect();
        let session_id = "sess-batch".to_string();
        // The approval rows' FKs (schema v37) require the session + run rows.
        memory
            .create_session(session_id.clone(), memory::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-1".to_string(),
                session_id: session_id.clone(),
                channel: "test".to_string(),
                user_id: None,
                model: "test".to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: Some("test".to_string()),
                status: "running".to_string(),
                started_at: chrono::Utc::now(),
                finished_at: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();

        let handle = tokio::spawn(async move { broker.request_command_approvals(approvals).await });

        // While the batch call is still polling, every pending row must
        // already exist (the N floater cards surface at once) — a
        // create-then-poll pattern per approval would only have the first. Wait
        // for the rows themselves: their existence is the event, and its
        // latency is not.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        'rows: loop {
            for id in &ids {
                let missing = memory
                    .read_agent_command_approval(&session_id, id)
                    .await
                    .unwrap()
                    .is_none();
                if missing {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the batch never created every pending row (missing {id})"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    continue 'rows;
                }
            }
            break;
        }
        assert!(
            !handle.is_finished(),
            "every row must exist while the batch is still polling"
        );
        for id in &ids {
            let row = memory
                .read_agent_command_approval(&session_id, id)
                .await
                .unwrap();
            assert_eq!(
                row.expect("the row exists").status,
                AgentCommandApprovalStatus::Pending
            );
        }

        // Resolve every row; each poll completes with its own answer.
        for (index, id) in ids.iter().enumerate() {
            memory
                .resolve_agent_command_approval(
                    &session_id,
                    id,
                    AgentCommandApprovalStatus::Approved,
                    Some(format!("answer-{index}")),
                )
                .await
                .unwrap();
        }
        let resolved = handle.await.unwrap().unwrap();
        assert_eq!(resolved.len(), 3);
        for (index, row) in resolved.iter().enumerate() {
            assert_eq!(row.status, AgentCommandApprovalStatus::Approved);
            assert_eq!(
                row.resolved_by.as_deref(),
                Some(format!("answer-{index}").as_str())
            );
        }
    }

    /// R14: a run-level cancel (`POST /runs/:run_id/cancel`) only cancels the
    /// supervisor's `CancellationToken` — the per-session flag map stays
    /// empty. A run parked at an approval must
    /// still deny within one poll tick instead of surviving its own
    /// cancellation for [`shared::types::APPROVAL_TIMEOUT`] (the supervisor
    /// already reports the run cancelled, so the client stream hangs open and
    /// the composer + floater strand).
    #[tokio::test]
    async fn poll_denies_within_one_tick_when_the_run_token_is_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let memory = broker_memory(&dir).await;
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let broker = AgentApprovalBroker {
            memory: Arc::clone(&memory),
            active_runs: Arc::new(RwLock::new(HashMap::new())),
            event_sink: Arc::new(RwLock::new(None)),
            // Deliberately empty: only the run token is cancelled.
            cancellations: Arc::new(RwLock::new(HashMap::new())),
            run_cancellation: Some(token),
            activity: ActivityEmitter::none(),
        };
        let session_id = "sess-run-cancel".to_string();
        memory
            .create_session(session_id.clone(), memory::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-rc".to_string(),
                session_id: session_id.clone(),
                channel: "test".to_string(),
                user_id: None,
                model: "test".to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: Some("test".to_string()),
                status: "running".to_string(),
                started_at: chrono::Utc::now(),
                finished_at: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();

        let approval = AgentCommandApproval::pending(
            session_id.clone(),
            "run-rc",
            "call-1",
            "process_exec",
            "ls",
            "ls",
        );
        let resolved = tokio::time::timeout(
            // One poll tick (2s) plus slack; without the token check the
            // broker would park for the full 30-minute APPROVAL_TIMEOUT and
            // this timeout would fire.
            std::time::Duration::from_secs(10),
            broker.request_command_approval(approval),
        )
        .await
        .expect("a run-token cancel must deny the parked approval within one poll tick")
        .unwrap();
        assert_eq!(resolved.status, AgentCommandApprovalStatus::Denied);
    }

    #[tokio::test]
    async fn timeout_approval_persists_the_resolution_event() {
        // The timeline must agree with the table: the row flips to timed_out
        // and the run's event stream records why the pending approval never
        // resolved — same contract as the operator-resolved paths.
        let dir = tempfile::tempdir().unwrap();
        let memory = broker_memory(&dir).await;
        let broker = AgentApprovalBroker {
            memory: Arc::clone(&memory),
            active_runs: Arc::new(RwLock::new(HashMap::new())),
            event_sink: Arc::new(RwLock::new(None)),
            cancellations: Arc::new(RwLock::new(HashMap::new())),
            run_cancellation: None,
            activity: ActivityEmitter::none(),
        };
        let session_id = "sess-timeout-event".to_string();
        memory
            .create_session(session_id.clone(), memory::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-timeout".to_string(),
                session_id: session_id.clone(),
                channel: "test".to_string(),
                user_id: None,
                model: "test".to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "running".to_string(),
                started_at: chrono::Utc::now(),
                finished_at: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 0,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: false,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: false,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
        let approval = AgentCommandApproval::pending(
            session_id,
            "run-timeout",
            "call-1",
            "process_exec",
            "ls",
            "ls",
        );

        let timed_out = broker.timeout_approval(&approval).await;

        assert_eq!(timed_out.status, AgentCommandApprovalStatus::TimedOut);
        let events = memory
            .read_agent_run_events("run-timeout".to_string())
            .await
            .unwrap();
        let event = events
            .iter()
            .find(|event| event.name == "command.approval_resolved")
            .expect("timed-out approval persists its resolution event");
        assert_eq!(event.run_id, "run-timeout");
        assert!(event.payload["status"] == "timed_out");
    }

    #[tokio::test]
    async fn batch_single_call_falls_back_to_sequential() {
        // The trait default (a broker without the batch override) still works
        // via one-at-a-time requests — the tool contract never depends on the
        // batch override existing.
        #[derive(Debug)]
        struct SequentialOnly;
        #[async_trait::async_trait]
        impl ToolApprovalBroker for SequentialOnly {
            async fn request_command_approval(
                &self,
                mut approval: AgentCommandApproval,
            ) -> shared::error::Result<AgentCommandApproval> {
                approval.status = AgentCommandApprovalStatus::Approved;
                approval.resolved_at = Some(chrono::Utc::now());
                Ok(approval)
            }
        }
        let broker = SequentialOnly;
        let approvals: Vec<AgentCommandApproval> = (0..2)
            .map(|i| {
                AgentCommandApproval::pending("s", "run", format!("c{i}"), "question", "Q", "Q")
            })
            .collect();
        let resolved = broker.request_command_approvals(approvals).await.unwrap();
        assert_eq!(resolved.len(), 2);
        assert!(resolved
            .iter()
            .all(|a| a.status == AgentCommandApprovalStatus::Approved));
    }
}

#[cfg(test)]
mod telemetry_tests {
    use super::*;

    #[test]
    fn telemetry_uses_the_report_resolved_window_not_the_global_default() {
        // The global `[agent.loop] context_window_tokens` stays at its 32k
        // historical literal; the usage report carries the resolved per-model
        // window (1M). Every telemetry consumer — the live meter, pressure
        // nudges, the auto-compaction trigger — must see the resolved value,
        // or a long-context model gets compacted at a few percent of its
        // real window.
        let mut config = config::Config::default();
        config.agent.loop_config.context_window_tokens = 32_000;
        let usage = ContextUsageReport {
            context_window_tokens: 1_000_000,
            ..Default::default()
        };

        let telemetry = OxLoopTelemetry::from_usage(
            &config,
            &usage,
            config.agent.loop_config.compression_threshold,
        );

        assert_eq!(telemetry.context_window_tokens, 1_000_000);
        assert!(telemetry.context_budget_tokens > 32_000);
    }

    #[test]
    fn telemetry_falls_back_to_the_global_default_when_the_report_has_none() {
        let mut config = config::Config::default();
        config.agent.loop_config.context_window_tokens = 32_000;
        let usage = ContextUsageReport::default();

        let telemetry = OxLoopTelemetry::from_usage(
            &config,
            &usage,
            config.agent.loop_config.compression_threshold,
        );

        assert_eq!(telemetry.context_window_tokens, 32_000);
    }
}

#[cfg(test)]
mod active_run_light_tests {
    use super::*;

    fn tool_call(id: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: "process_exec".to_string(),
            arguments: serde_json::json!({"command": "sleep", "args": ["120"]}),
        }
    }

    fn tool_result(_id: &str) -> ToolResult {
        ToolResult {
            tool_name: "process_exec".to_string(),
            output: "done".to_string(),
            error: None,
            data: None,
        }
    }

    fn step(iteration: usize, in_flight: bool) -> AgentStep {
        AgentStep {
            iteration,
            llm_content: String::new(),
            finish_reason: None,
            tool_calls: vec![tool_call(&format!("call-{iteration}"))],
            tool_results: if in_flight {
                Vec::new()
            } else {
                vec![tool_result(&format!("call-{iteration}"))]
            },
            started_at: chrono::Utc::now(),
            finished_at: None,
            llm_reasoning: None,
        }
    }

    fn run_with(steps: Vec<AgentStep>, event_stamps: &[&str]) -> RunState {
        RunState {
            run_id: "run-1".to_string(),
            runtime: "oxloop".to_string(),
            session_id: "s1".to_string(),
            channel: "test".to_string(),
            user_id: None,
            model: "test-model".to_string(),
            status: RunStatus::Running,
            current_iteration: Some(2),
            holds: HoldState::default(),
            compacted: false,
            telemetry: OxLoopTelemetry {
                estimated_prompt_tokens: 0,
                context_budget_tokens: 0,
                context_window_tokens: 0,
                context_pressure: 0.0,
                compressed_history_ratio: 0.0,
                protected_recent_messages: 0,
                summarized_messages: 0,
                tool_schema_count: 0,
            },
            started_at: chrono::Utc::now(),
            finished_at: None,
            events: event_stamps
                .iter()
                .map(|stamp| OxLoopEvent {
                    name: "oxloop.test".to_string(),
                    iteration: None,
                    message: String::new(),
                    timestamp: stamp.parse().unwrap(),
                    payload: None,
                })
                .collect(),
            steps,
            command_approvals: Vec::new(),
        }
    }

    #[test]
    fn active_run_light_names_the_newest_in_flight_step_and_stamp() {
        // The strip's server truth: the newest step whose calls outnumber its
        // results, even when an older step settled first.
        let run = run_with(
            vec![step(1, false), step(2, true)],
            &["2026-09-24T10:00:01Z", "2026-09-24T10:00:05Z"],
        );
        let light = ActiveRunLight::from_run(&run);
        assert_eq!(light.running_step.as_ref().unwrap().iteration, 2);
        assert_eq!(
            light.last_event_at,
            Some("2026-09-24T10:00:05Z".parse().unwrap())
        );
        assert_eq!(light.status, RunStatus::Running);
        assert_eq!(light.current_iteration, Some(2));
    }

    #[test]
    fn active_run_light_from_supervisor_ticket_is_liveness_only() {
        // The registry fallback's shape: identity + liveness from the
        // dispatch ticket; loop-derived detail stays absent, which the
        // run-watch consumers already tolerate.
        let ticket = shared::supervisor::RunTicket {
            run_id: "run-ticket-1".to_string(),
            session_id: Some("session-ticket-1".to_string()),
            kind: shared::supervisor::RunKind::Chat,
            parent_run_id: None,
            generation_id: 3,
            created_at: chrono::Utc::now(),
        };
        let light = ActiveRunLight::from_supervisor_ticket(&ticket);
        assert_eq!(light.run_id, "run-ticket-1");
        assert_eq!(
            light.session_id,
            SessionId::from("session-ticket-1".to_string())
        );
        assert_eq!(light.status, RunStatus::Running);
        assert_eq!(light.runtime, OXLOOP_RUNTIME);
        assert_eq!(light.current_iteration, None);
        assert_eq!(light.last_event_at, None);
        assert_eq!(light.finished_at, None);
        assert!(light.running_step.is_none());
    }

    #[test]
    fn active_run_light_reports_no_in_flight_step_when_all_settled() {
        let run = run_with(
            vec![step(1, false), step(2, false)],
            &["2026-09-24T10:00:01Z"],
        );
        let light = ActiveRunLight::from_run(&run);
        assert!(light.running_step.is_none());
        assert_eq!(
            light.last_event_at,
            Some("2026-09-24T10:00:01Z".parse().unwrap())
        );
    }
}
